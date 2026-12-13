package com.aura.files

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.OpenableColumns
import android.provider.Settings
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.aura.files.nativecore.FsEntry
import com.aura.files.ui.components.*
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.screens.*
import com.aura.files.ui.state.AuraViewModel
import com.aura.files.ui.state.BuiltInViewer
import com.aura.files.ui.state.MainTab
import com.aura.files.ui.theme.AuraFilesTheme
import com.aura.files.ui.theme.LocalAuraColors
import java.io.File

class MainActivity : ComponentActivity() {

    private val viewModel: AuraViewModel by viewModels()
    private var hasStoragePermissionState by mutableStateOf(false)

    private val legacyPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) {
        refreshStoragePermission()
    }

    private val manageStorageLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) {
        refreshStoragePermission()
    }

    private val appendFilesLauncher = registerForActivityResult(
        ActivityResultContracts.OpenMultipleDocuments()
    ) { uris ->
        val paths = uris.mapNotNull { resolveUriToLocalPath(it, "append") }
        if (paths.isNotEmpty()) viewModel.appendFilesToCurrentAura(paths)
    }

    private val addCompressSourcesLauncher = registerForActivityResult(
        ActivityResultContracts.OpenMultipleDocuments()
    ) { uris ->
        val paths = uris.mapNotNull { resolveUriToLocalPath(it, "compress_add") }
        if (paths.isNotEmpty()) viewModel.addSourcesToCompressDraft(paths)
    }

    private val importKeyFileLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        val path = uri?.let { resolveUriToLocalPath(it, "key_import") } ?: return@registerForActivityResult
        val label = File(path).nameWithoutExtension.ifBlank { viewModel.currentStrings.importedKeyDefaultLabel }
        viewModel.importKeyFile(path, label, setDefault = false)
    }

    private val pickLabFileLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        val path = uri?.let { resolveUriToLocalPath(it, "hybr_lab") } ?: return@registerForActivityResult
        viewModel.probeFileInCodecLab(path)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        refreshStoragePermission()
        handleIncomingIntent(intent)

        setContent {
            val state by viewModel.uiState.collectAsStateWithLifecycle()
            val activeOp by viewModel.activeOperation.collectAsStateWithLifecycle()
            val snackbarHostState = remember { SnackbarHostState() }

            LaunchedEffect(Unit) {
                viewModel.messages.collect { msg ->
                    snackbarHostState.showSnackbar(msg, duration = SnackbarDuration.Short)
                }
            }

            LaunchedEffect(Unit) {
                viewModel.openPreviewFile.collect { path ->
                    openLocalPathWithSystem(path)
                }
            }

            AuraFilesTheme(darkTheme = state.darkTheme, language = state.language) {
                if (state.engineError != null && !state.engineReady) {
                    NativeEngineErrorGate(
                        error = state.engineError!!,
                        onRetry = { viewModel.bootstrap() },
                    )
                } else if (!hasStoragePermissionState) {
                    StoragePermissionGate(
                        onGrantClick = { requestStorageAccess() },
                    )
                } else {
                    AuraRootContent(
                        viewModel = viewModel,
                        snackbarHostState = snackbarHostState,
                        onOpenExternalFile = { entry -> openFileWithSystem(entry) },
                        onOpenExternalPath = { path -> openLocalPathWithSystem(path) },
                        onShareFile = { entry -> shareFileWithSystem(entry) },
                        onSharePath = { path -> shareLocalPathWithSystem(path) },
                        onPickFilesToAppend = { appendFilesLauncher.launch(arrayOf("*/*")) },
                        onPickMoreCompressSources = { addCompressSourcesLauncher.launch(arrayOf("*/*")) },
                        onPickKeyFileToImport = { importKeyFileLauncher.launch(arrayOf("*/*")) },
                        onPickFileForLab = { pickLabFileLauncher.launch(arrayOf("*/*")) },
                    )
                }

                activeOp?.let { op ->
                    OperationProgressOverlay(
                        operation = op,
                        onCancel = { viewModel.cancelActiveOperation() },
                    )
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIncomingIntent(intent)
    }

    override fun onResume() {
        super.onResume()
        refreshStoragePermission()
    }

    private fun refreshStoragePermission() {
        val granted = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            ContextCompat.checkSelfPermission(this, Manifest.permission.READ_EXTERNAL_STORAGE) ==
                PackageManager.PERMISSION_GRANTED
        }
        val wasGranted = hasStoragePermissionState
        hasStoragePermissionState = granted
        if (granted && !wasGranted) {
            viewModel.refreshDashboard()
            val panes = viewModel.uiState.value.panes
            viewModel.loadDirectory(panes[0].currentPath, 0)
            viewModel.loadDirectory(panes[1].currentPath, 1)
        }
    }

    private fun requestStorageAccess() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val uri = Uri.parse("package:$packageName")
            val intent = Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, uri)
            runCatching { manageStorageLauncher.launch(intent) }
                .onFailure {
                    manageStorageLauncher.launch(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
                }
        } else {
            legacyPermissionLauncher.launch(
                arrayOf(
                    Manifest.permission.READ_EXTERNAL_STORAGE,
                    Manifest.permission.WRITE_EXTERNAL_STORAGE,
                )
            )
        }
    }

    private fun handleIncomingIntent(intent: Intent?) {
        if (intent?.action != Intent.ACTION_VIEW) return
        val uri = intent.data ?: return
        val path = resolveUriToLocalPath(uri) ?: return
        viewModel.openArchive(path)
    }

    private fun resolveUriToLocalPath(uri: Uri, bucket: String = "incoming"): String? {
        if (uri.scheme == "file") return uri.path
        if (uri.scheme == "content") {
            return runCatching {
                var displayName: String? = null
                contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                    if (c.moveToFirst()) {
                        val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                        if (idx >= 0) displayName = c.getString(idx)
                    }
                }
                val safeName = (displayName ?: uri.lastPathSegment?.substringAfterLast('/') ?: "file.bin")
                    .replace('/', '_')
                    .replace('\\', '_')
                val dest = File(cacheDir, "$bucket/$safeName")
                dest.parentFile?.mkdirs()
                contentResolver.openInputStream(uri)?.use { input ->
                    dest.outputStream().use { output -> input.copyTo(output) }
                }
                dest.absolutePath
            }.getOrNull()
        }
        return null
    }

    private fun openLocalPathWithSystem(path: String) {
        val file = File(path)
        val ext = file.extension.lowercase()
        openFileUriWithSystem(file, ext)
    }

    private fun openFileWithSystem(entry: FsEntry) {
        openFileUriWithSystem(File(entry.path), entry.extension)
    }

    private fun openFileUriWithSystem(file: File, extension: String) {
        runCatching {
            val uri = FileProvider.getUriForFile(this, "$packageName.fileprovider", file)
            val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) ?: "*/*"
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, mime)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            startActivity(Intent.createChooser(intent, viewModel.currentStrings.openWithChooser))
        }.onFailure {
            Toast.makeText(this, viewModel.currentStrings.noAppToOpenToast, Toast.LENGTH_SHORT).show()
        }
    }

    private fun shareFileWithSystem(entry: FsEntry) {
        shareLocalPathWithSystem(entry.path)
    }

    private fun shareLocalPathWithSystem(path: String) {
        runCatching {
            val file = File(path)
            val uri = FileProvider.getUriForFile(this, "$packageName.fileprovider", file)
            val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "*/*"
            val intent = Intent(Intent.ACTION_SEND).apply {
                type = mime
                putExtra(Intent.EXTRA_STREAM, uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            startActivity(Intent.createChooser(intent, viewModel.currentStrings.shareFileChooser))
        }.onFailure {
            Toast.makeText(this, viewModel.currentStrings.shareFailedToast, Toast.LENGTH_SHORT).show()
        }
    }
}

@Composable
private fun AuraRootContent(
    viewModel: AuraViewModel,
    snackbarHostState: SnackbarHostState,
    onOpenExternalFile: (FsEntry) -> Unit,
    onOpenExternalPath: (String) -> Unit,
    onShareFile: (FsEntry) -> Unit,
    onSharePath: (String) -> Unit,
    onPickFilesToAppend: () -> Unit,
    onPickMoreCompressSources: () -> Unit,
    onPickKeyFileToImport: () -> Unit,
    onPickFileForLab: () -> Unit,
) {
    val state by viewModel.uiState.collectAsStateWithLifecycle()
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val activePane = state.activePane

    val canNavigateBackInFiles = state.activeTab == MainTab.Files && (
        activePane.archiveViewer != null ||
            activePane.selectedPaths.isNotEmpty() ||
            activePane.searchResults != null ||
            activePane.activeCategoryFilter != null ||
            activePane.currentPath != state.rootStoragePath
        )

    BackHandler(enabled = state.compressDraft != null || canNavigateBackInFiles) {
        when {
            state.compressDraft != null -> viewModel.dismissCompressDraft()
            else -> viewModel.navigateUp()
        }
    }

    when (val viewer = state.builtInViewer) {
        is BuiltInViewer.TextEditor -> {
            TextEditorScreen(
                path = viewer.path,
                readOnly = viewer.readOnly,
                onClose = viewModel::closeBuiltInViewer,
                onSaved = { msg ->
                    viewModel.notifyMessage(msg)
                    File(viewer.path).parent?.let { viewModel.refreshBothPanesIfMatching(it) }
                },
                onOpenExternally = onOpenExternalPath,
            )
            return
        }
        is BuiltInViewer.ImageGallery -> {
            ImageViewerScreen(
                paths = viewer.paths,
                initialIndex = viewer.initialIndex,
                onClose = viewModel::closeBuiltInViewer,
                onShare = onSharePath,
                onOpenExternally = onOpenExternalPath,
            )
            return
        }
        is BuiltInViewer.AudioPlayer -> {
            AudioPlayerScreen(
                paths = viewer.paths,
                initialIndex = viewer.initialIndex,
                onClose = viewModel::closeBuiltInViewer,
                onShare = onSharePath,
                onOpenExternally = onOpenExternalPath,
            )
            return
        }
        is BuiltInViewer.VideoPlayer -> {
            VideoPlayerScreen(
                path = viewer.path,
                onClose = viewModel::closeBuiltInViewer,
                onShare = onSharePath,
                onOpenExternally = onOpenExternalPath,
            )
            return
        }
        null -> Unit
    }

    if (state.compressDraft != null) {
        CompressScreen(
            draft = state.compressDraft!!,
            vaultUnlocked = state.vaultStatus?.unlocked == true,
            vaultKeys = state.vaultKeys,
            onUpdateDraft = viewModel::updateCompressDraft,
            onPickMoreSources = onPickMoreCompressSources,
            onOpenVaultTab = {
                viewModel.dismissCompressDraft()
                viewModel.setTab(MainTab.Vault)
            },
            onCancel = viewModel::dismissCompressDraft,
            onStartCompress = viewModel::executeCompress,
        )
    } else {
        Scaffold(
            containerColor = aura.bg,
            snackbarHost = { SnackbarHost(snackbarHostState) },
            bottomBar = {
                Column {
                    HorizontalDivider(thickness = 0.5.dp, color = aura.line.copy(alpha = 0.8f))
                    NavigationBar(
                        containerColor = aura.bg,
                        tonalElevation = 0.dp,
                    ) {
                        val navColors = NavigationBarItemDefaults.colors(
                            selectedIconColor = aura.accent,
                            selectedTextColor = aura.accent,
                            indicatorColor = aura.accentWash,
                            unselectedIconColor = aura.muted,
                            unselectedTextColor = aura.muted,
                        )
                        NavigationBarItem(
                            selected = state.activeTab == MainTab.Home,
                            onClick = { viewModel.setTab(MainTab.Home) },
                            icon = { Icon(Icons.Rounded.Home, null) },
                            label = { Text(s.tabHome) },
                            colors = navColors,
                        )
                        NavigationBarItem(
                            selected = state.activeTab == MainTab.Files,
                            onClick = { viewModel.setTab(MainTab.Files) },
                            icon = { Icon(Icons.Rounded.Folder, null) },
                            label = { Text(s.tabFiles) },
                            colors = navColors,
                        )
                        NavigationBarItem(
                            selected = state.activeTab == MainTab.Vault,
                            onClick = { viewModel.setTab(MainTab.Vault) },
                            icon = { Icon(Icons.Rounded.Shield, null) },
                            label = { Text(s.tabVault) },
                            colors = navColors,
                        )
                        NavigationBarItem(
                            selected = state.activeTab == MainTab.Lab,
                            onClick = { viewModel.setTab(MainTab.Lab) },
                            icon = { Icon(Icons.Rounded.Tune, null) },
                            label = { Text(s.tabSettings) },
                            colors = navColors,
                        )
                    }
                }
            },
        ) { padding ->
            Box(modifier = Modifier.padding(padding)) {
                when (state.activeTab) {
                    MainTab.Home -> HomeDashboardScreen(
                        state = state,
                        onRefresh = viewModel::refreshDashboard,
                        onToggleTheme = viewModel::toggleTheme,
                        onOpenPath = { path ->
                            viewModel.setTab(MainTab.Files)
                            viewModel.loadDirectory(path)
                        },
                        onOpenCategory = viewModel::openCategoryFromDashboard,
                        onOpenArchive = { viewModel.openArchive(it) },
                        onOpenVault = { viewModel.setTab(MainTab.Vault) },
                    )
                    MainTab.Files -> DualPaneBrowserScreen(
                        state = state,
                        viewModel = viewModel,
                        onOpenExternalFile = onOpenExternalFile,
                        onShareFile = onShareFile,
                        onPickFilesToAppend = onPickFilesToAppend,
                    )
                    MainTab.Vault -> VaultScreen(
                        state = state,
                        onCreateVault = viewModel::createVault,
                        onUnlockVault = viewModel::unlockVault,
                        onLockVault = viewModel::lockVault,
                        onChangeMasterPassword = viewModel::changeVaultMasterPassword,
                        onGenerateKeypair = viewModel::generateMlKemKeypair,
                        onPickKeyFileToImport = onPickKeyFileToImport,
                        onImportPublicKeyB64 = viewModel::importPublicKeyB64,
                        onSetDefaultKey = viewModel::setDefaultKey,
                        onExportPublicKey = viewModel::exportPublicKey,
                        onExportKeypair = viewModel::exportKeypairToDownloads,
                        onRemoveKey = viewModel::removeVaultKey,
                        onRemovePassword = viewModel::removeSavedPassword,
                        onClearPasswords = viewModel::clearSavedPasswords,
                    )
                    MainTab.Lab -> CodecLabAndSettingsScreen(
                        state = state,
                        onToggleTheme = viewModel::toggleTheme,
                        onChangeLanguage = viewModel::setLanguage,
                        onChangeDefaults = viewModel::setDefaultArchiveSettings,
                        onPickFileForLab = onPickFileForLab,
                        onRunHybrProbe = viewModel::probeFileInCodecLab,
                    )
                }
            }
        }
    }

    // Global Dialogs
    state.pendingArchiveAuth?.let { pending ->
        ArchiveAuthDialog(
            pending = pending,
            vaultUnlocked = state.vaultStatus?.unlocked == true,
            vaultKeys = state.vaultKeys,
            onOpenVaultTab = { viewModel.setTab(MainTab.Vault) },
            onDismiss = viewModel::dismissPendingArchiveAuth,
            onUnlockWithPassword = { pw, remember ->
                viewModel.openArchive(
                    pending.archivePath,
                    password = pw,
                    rememberPassword = remember,
                    paneIndex = pending.paneIndex,
                )
            },
            onUnlockWithKey = { fp ->
                viewModel.openArchive(
                    pending.archivePath,
                    keyFingerprint = fp,
                    paneIndex = pending.paneIndex,
                )
            },
        )
    }

    state.inspectedDetails?.let { details ->
        FileDetailsDialog(
            details = details,
            onDismiss = viewModel::dismissFileDetails,
            onOpenInCodecLab = { viewModel.probeFileInCodecLab(it) },
        )
    }

    state.exportedPublicKey?.let { exported ->
        ExportedPublicKeyDialog(
            exported = exported,
            onDismiss = viewModel::dismissExportedPublicKey,
        )
    }
}

@Composable
private fun NativeEngineErrorGate(error: String, onRetry: () -> Unit) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    Surface(color = aura.bg, modifier = Modifier.fillMaxSize()) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(24.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            AuraSurfaceCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.padding(24.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Icon(Icons.Rounded.ErrorOutline, null, tint = aura.bad, modifier = Modifier.size(44.dp))
                    Text(s.nativeCoreErrorTitle, style = MaterialTheme.typography.headlineSmall, color = aura.text)
                    Text(error, style = MaterialTheme.typography.bodyMedium, color = aura.bad)
                    Text(
                        s.nativeCoreErrorHint,
                        style = MaterialTheme.typography.bodyMedium,
                        color = aura.sub,
                    )
                    Button(onClick = onRetry, modifier = Modifier.fillMaxWidth()) {
                        Text(s.retryLoadBtn)
                    }
                }
            }
        }
    }
}

@Composable
private fun StoragePermissionGate(onGrantClick: () -> Unit) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    Surface(color = aura.bg, modifier = Modifier.fillMaxSize()) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(24.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            AuraSurfaceCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.padding(24.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Icon(
                        imageVector = Icons.Rounded.FolderSpecial,
                        contentDescription = null,
                        tint = aura.accent,
                        modifier = Modifier.size(48.dp),
                    )
                    Text(
                        text = s.storagePermissionTitle,
                        style = MaterialTheme.typography.headlineSmall,
                        color = aura.text,
                    )
                    Text(
                        text = s.storagePermissionDesc,
                        style = MaterialTheme.typography.bodyMedium,
                        color = aura.sub,
                    )
                    Button(
                        onClick = onGrantClick,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(s.grantAccessBtn)
                    }
                }
            }
        }
    }
}
