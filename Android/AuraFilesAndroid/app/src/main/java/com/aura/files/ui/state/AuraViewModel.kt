package com.aura.files.ui.state

import android.app.Application
import android.content.Context
import android.os.Environment
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.aura.files.AuraFilesApp
import com.aura.files.nativecore.*
import com.aura.files.ui.i18n.AppLanguage
import com.aura.files.ui.i18n.AuraI18n
import com.aura.files.ui.i18n.AuraStrings
import com.aura.files.ui.theme.AuraFormatters
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.*
import kotlinx.coroutines.launch
import java.io.File

enum class MainTab { Home, Files, Vault, Lab }

sealed class BuiltInViewer {
    data class TextEditor(val path: String, val readOnly: Boolean = false) : BuiltInViewer()
    data class ImageGallery(val paths: List<String>, val initialIndex: Int) : BuiltInViewer()
    data class AudioPlayer(val paths: List<String>, val initialIndex: Int) : BuiltInViewer()
    data class VideoPlayer(val path: String) : BuiltInViewer()
}

enum class ClipboardMode { Copy, Move }

sealed class ClipboardState {
    data class FsItems(
        val mode: ClipboardMode,
        val paths: List<String>,
    ) : ClipboardState()

    data class ArchiveEntries(
        val archivePath: String,
        val archiveName: String,
        val indices: List<Int>,
        val itemCount: Int,
        val flatExtract: Boolean,
        val password: String? = null,
        val keyFingerprint: String? = null,
    ) : ClipboardState()
}

data class PendingArchiveAuth(
    val archivePath: String,
    val probe: ArchiveProbe,
    val paneIndex: Int = 0,
    val errorMessage: String? = null,
)

data class ArchiveViewerState(
    val archivePath: String,
    val listing: ArchiveListing,
    val currentVirtualDir: String = "",
    val searchQuery: String = "",
    val selectedIndices: Set<Int> = emptySet(),
    val activePassword: String? = null,
    val activeKeyFingerprint: String? = null,
    val lastVerifyResult: VerifyResult? = null,
)

data class BrowserPaneState(
    val currentPath: String,
    val dirListing: DirListing? = null,
    val browserLoading: Boolean = false,
    val showHidden: Boolean = false,
    val sortBy: String = "name",
    val sortDescending: Boolean = false,
    val searchQuery: String = "",
    val searchResults: List<FsEntry>? = null,
    val activeCategoryFilter: String? = null,
    val selectedPaths: Set<String> = emptySet(),
    val gridMode: Boolean = false,
    val archiveViewer: ArchiveViewerState? = null,
) {
    fun tabTitle(storageLabel: String): String =
        archiveViewer?.let { File(it.archivePath).name }
            ?: File(currentPath).name.ifBlank { storageLabel }
}

data class CompressDraft(
    val sources: List<String>,
    val outputDir: String,
    val outputName: String,
    val format: String = "aura",
    val level: Int = 9,
    val method: String = "hybr",
    val dedup: Boolean = true,
    val volumeSizeMb: Long? = null,
    val authMode: String = "none",
    val password: String = "",
    val selectedKeyFingerprint: String? = null,
    val rememberInVault: Boolean = true,
)

private fun defaultPane2Path(root: String): String {
    val dl = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
    return if (dl != null && dl.exists() && dl.isDirectory) dl.absolutePath else root
}

data class AuraUiState(
    val darkTheme: Boolean = true,
    val language: AppLanguage = AppLanguage.System,
    val defaultFormat: String = "aura",
    val defaultLevel: Int = 9,
    val activeTab: MainTab = MainTab.Home,
    val engineReady: Boolean = false,
    val engineError: String? = null,
    val codecInfo: CodecInfo? = null,

    // Dashboard
    val rootStoragePath: String = Environment.getExternalStorageDirectory().absolutePath,
    val storageInfo: StorageInfo? = null,
    val categoryScan: CategoryScan? = null,
    val dashboardLoading: Boolean = false,

    // Dual-pane File & Archive Browser
    val activePaneIndex: Int = 0,
    val panes: List<BrowserPaneState> = listOf(
        BrowserPaneState(Environment.getExternalStorageDirectory().absolutePath),
        BrowserPaneState(defaultPane2Path(Environment.getExternalStorageDirectory().absolutePath)),
    ),
    val clipboard: ClipboardState? = null,

    // Global Archive Auth, Compress Creator & Built-in Viewers
    val pendingArchiveAuth: PendingArchiveAuth? = null,
    val compressDraft: CompressDraft? = null,
    val builtInViewer: BuiltInViewer? = null,

    // Vault
    val vaultStatus: VaultStatus? = null,
    val vaultKeys: List<KeyCard> = emptyList(),
    val vaultBindings: List<ArchiveBindingItem> = emptyList(),
    val vaultPasswords: List<SavedPasswordItem> = emptyList(),
    val vaultBusy: Boolean = false,

    // Codec Lab
    val lastHybrProbe: HybrProbeResult? = null,

    // Modal details
    val inspectedDetails: FileDetails? = null,
    val exportedPublicKey: ExportedPublicKey? = null,
) {
    val activePane: BrowserPaneState
        get() = panes[activePaneIndex.coerceIn(0, panes.lastIndex)]

    fun otherPane(paneIndex: Int): BrowserPaneState {
        val otherIdx = if (paneIndex == 0) 1 else 0
        return panes[otherIdx.coerceIn(0, panes.lastIndex)]
    }
}

class AuraViewModel(application: Application) : AndroidViewModel(application) {
    private val app = application as AuraFilesApp
    private val repo: AuraRepository = app.repository
    private val prefs = application.getSharedPreferences("aura_files_prefs", Context.MODE_PRIVATE)

    private val _uiState = MutableStateFlow(
        AuraUiState(
            darkTheme = prefs.getBoolean("dark_theme", true),
            language = AppLanguage.fromCode(prefs.getString("app_language", "system")),
            defaultFormat = prefs.getString("default_format", "aura") ?: "aura",
            defaultLevel = prefs.getInt("default_level", 9),
        )
    )
    val uiState: StateFlow<AuraUiState> = _uiState.asStateFlow()

    val currentStrings: AuraStrings
        get() = AuraI18n.resolve(_uiState.value.language)

    private val s: AuraStrings
        get() = currentStrings

    val activeOperation: StateFlow<ActiveOperation?> = repo.activeOperation

    private val _messages = MutableSharedFlow<String>(extraBufferCapacity = 8)
    val messages: SharedFlow<String> = _messages.asSharedFlow()

    private val _openPreviewFile = MutableSharedFlow<String>(extraBufferCapacity = 4)
    val openPreviewFile: SharedFlow<String> = _openPreviewFile.asSharedFlow()

    private val loadDirJobs = arrayOfNulls<Job>(2)
    private val searchJobs = arrayOfNulls<Job>(2)
    private var dashboardJob: Job? = null

    init {
        repo.stringsProvider = { s }
        bootstrap()
    }

    private fun updatePane(paneIndex: Int, transform: (BrowserPaneState) -> BrowserPaneState) {
        val idx = paneIndex.coerceIn(0, 1)
        _uiState.update { st ->
            val updated = st.panes.toMutableList()
            updated[idx] = transform(updated[idx])
            st.copy(panes = updated)
        }
    }

    private fun pane(paneIndex: Int): BrowserPaneState =
        _uiState.value.panes[paneIndex.coerceIn(0, 1)]

    fun bootstrap() {
        viewModelScope.launch {
            val res = repo.initEngine()
            res.onSuccess { info ->
                _uiState.update {
                    it.copy(engineReady = true, engineError = null, codecInfo = info)
                }
                refreshVaultStatus()
                refreshDashboard()
                loadDirectory(pane(0).currentPath, paneIndex = 0)
                loadDirectory(pane(1).currentPath, paneIndex = 1)
            }.onFailure { err ->
                _uiState.update {
                    it.copy(engineReady = false, engineError = err.message ?: s.errEngineInit)
                }
            }
        }
    }

    private fun toast(msg: String) {
        _messages.tryEmit(msg)
    }

    fun setTab(tab: MainTab) {
        _uiState.update { it.copy(activeTab = tab) }
        when (tab) {
            MainTab.Home -> if (_uiState.value.categoryScan == null) refreshDashboard()
            MainTab.Files -> {
                if (pane(0).dirListing == null) loadDirectory(pane(0).currentPath, 0)
                if (pane(1).dirListing == null) loadDirectory(pane(1).currentPath, 1)
            }
            MainTab.Vault -> refreshVaultStatus()
            MainTab.Lab -> Unit
        }
    }

    fun setActivePane(paneIndex: Int) {
        val idx = paneIndex.coerceIn(0, 1)
        if (_uiState.value.activePaneIndex != idx) {
            _uiState.update { it.copy(activePaneIndex = idx) }
        }
        if (pane(idx).dirListing == null) {
            loadDirectory(pane(idx).currentPath, idx)
        }
    }

    fun toggleTheme(dark: Boolean) {
        prefs.edit().putBoolean("dark_theme", dark).apply()
        _uiState.update { it.copy(darkTheme = dark) }
    }

    fun setLanguage(language: AppLanguage) {
        prefs.edit().putString("app_language", language.code).apply()
        _uiState.update { it.copy(language = language) }
    }

    fun setDefaultArchiveSettings(format: String, level: Int) {
        prefs.edit()
            .putString("default_format", format)
            .putInt("default_level", level)
            .apply()
        _uiState.update { it.copy(defaultFormat = format, defaultLevel = level) }
    }

    fun cancelActiveOperation() = repo.cancelActiveOperation()

    // -----------------------------------------------------------------------
    // Dashboard & Dual-Pane File Browser
    // -----------------------------------------------------------------------

    fun refreshDashboard() {
        val root = _uiState.value.rootStoragePath
        dashboardJob?.cancel()
        dashboardJob = viewModelScope.launch {
            _uiState.update { it.copy(dashboardLoading = true) }
            val storage = repo.storageInfo(root).getOrNull()
            if (storage != null) {
                _uiState.update { it.copy(storageInfo = storage) }
            }
            val scan = repo.scanCategories(root, maxDepth = 5).getOrNull()
            _uiState.update {
                it.copy(
                    categoryScan = scan ?: it.categoryScan,
                    dashboardLoading = false,
                )
            }
        }
    }

    fun openCategoryFromDashboard(category: String) {
        val root = _uiState.value.rootStoragePath
        val idx = _uiState.value.activePaneIndex
        searchJobs[idx]?.cancel()
        loadDirJobs[idx]?.cancel()
        _uiState.update { it.copy(activeTab = MainTab.Files) }
        updatePane(idx) {
            it.copy(
                archiveViewer = null,
                activeCategoryFilter = category,
                searchQuery = "",
                selectedPaths = emptySet(),
                browserLoading = true,
            )
        }
        searchJobs[idx] = viewModelScope.launch {
            repo.searchFiles(root, "", category = category, showHidden = pane(idx).showHidden)
                .onSuccess { results ->
                    updatePane(idx) { it.copy(searchResults = results, browserLoading = false) }
                }
                .onFailure { err ->
                    updatePane(idx) { it.copy(browserLoading = false) }
                    toast(err.message ?: s.errSearch)
                }
        }
    }

    fun loadDirectory(path: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        val idx = paneIndex.coerceIn(0, 1)
        loadDirJobs[idx]?.cancel()
        searchJobs[idx]?.cancel()
        loadDirJobs[idx] = viewModelScope.launch {
            updatePane(idx) {
                it.copy(
                    currentPath = path,
                    archiveViewer = null,
                    browserLoading = true,
                    selectedPaths = emptySet(),
                    searchResults = null,
                    searchQuery = "",
                    activeCategoryFilter = null,
                )
            }
            val p = pane(idx)
            repo.listDir(path, p.showHidden, p.sortBy, p.sortDescending)
                .onSuccess { listing ->
                    updatePane(idx) { it.copy(dirListing = listing, browserLoading = false) }
                }
                .onFailure { err ->
                    updatePane(idx) { it.copy(browserLoading = false) }
                    toast(err.message ?: s.errOpenDir)
                }
        }
    }

    fun refreshBothPanesIfMatching(dirPath: String) {
        for (i in 0..1) {
            val p = pane(i)
            if (p.archiveViewer == null && p.currentPath == dirPath) {
                loadDirectory(dirPath, i)
            }
        }
    }

    fun navigateUp(paneIndex: Int = _uiState.value.activePaneIndex): Boolean {
        val idx = paneIndex.coerceIn(0, 1)
        val p = pane(idx)
        val viewer = p.archiveViewer
        if (viewer != null) {
            if (viewer.selectedIndices.isNotEmpty()) {
                clearArchiveSelection(idx)
                return true
            }
            if (viewer.currentVirtualDir.isNotEmpty()) {
                setArchiveVirtualDir(viewer.currentVirtualDir.substringBeforeLast('/', ""), idx)
                return true
            }
            closeArchiveViewer(idx)
            return true
        }
        if (p.selectedPaths.isNotEmpty()) {
            clearSelection(idx)
            return true
        }
        if (p.searchResults != null || p.activeCategoryFilter != null) {
            loadDirectory(p.currentPath, idx)
            return true
        }
        val parent = p.dirListing?.parent ?: return false
        val root = _uiState.value.rootStoragePath
        if (p.currentPath == root) return false
        loadDirectory(parent, idx)
        return true
    }

    fun updateSort(sortBy: String, descending: Boolean, paneIndex: Int = _uiState.value.activePaneIndex) {
        val idx = paneIndex.coerceIn(0, 1)
        updatePane(idx) { it.copy(sortBy = sortBy, sortDescending = descending) }
        loadDirectory(pane(idx).currentPath, idx)
    }

    fun toggleShowHidden(paneIndex: Int = _uiState.value.activePaneIndex) {
        val idx = paneIndex.coerceIn(0, 1)
        updatePane(idx) { it.copy(showHidden = !it.showHidden) }
        loadDirectory(pane(idx).currentPath, idx)
    }

    fun toggleGridMode(paneIndex: Int = _uiState.value.activePaneIndex) {
        updatePane(paneIndex) { it.copy(gridMode = !it.gridMode) }
    }

    fun searchInCurrentDir(query: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        val idx = paneIndex.coerceIn(0, 1)
        updatePane(idx) { it.copy(searchQuery = query) }
        searchJobs[idx]?.cancel()
        if (query.isBlank()) {
            updatePane(idx) {
                it.copy(searchResults = null, activeCategoryFilter = null, browserLoading = false)
            }
            return
        }
        searchJobs[idx] = viewModelScope.launch {
            delay(180)
            updatePane(idx) { it.copy(browserLoading = true) }
            val p = pane(idx)
            repo.searchFiles(p.currentPath, query, showHidden = p.showHidden)
                .onSuccess { list ->
                    updatePane(idx) { it.copy(searchResults = list, browserLoading = false) }
                }
                .onFailure { err ->
                    updatePane(idx) { it.copy(browserLoading = false) }
                    toast(err.message ?: s.errSearch)
                }
        }
    }

    fun toggleSelectPath(path: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        updatePane(paneIndex) { p ->
            val next = p.selectedPaths.toMutableSet()
            if (!next.add(path)) next.remove(path)
            p.copy(selectedPaths = next)
        }
    }

    fun selectAllVisible(paneIndex: Int = _uiState.value.activePaneIndex) {
        val p = pane(paneIndex)
        val visible = p.searchResults ?: p.dirListing?.entries.orEmpty()
        updatePane(paneIndex) { it.copy(selectedPaths = visible.map { e -> e.path }.toSet()) }
    }

    fun clearSelection(paneIndex: Int = _uiState.value.activePaneIndex) {
        updatePane(paneIndex) { it.copy(selectedPaths = emptySet()) }
    }

    // -----------------------------------------------------------------------
    // Unified Cross-Pane & Archive Clipboard
    // -----------------------------------------------------------------------

    fun setFsClipboard(mode: ClipboardMode, paths: List<String>, paneIndex: Int = _uiState.value.activePaneIndex) {
        if (paths.isEmpty()) return
        updatePane(paneIndex) { it.copy(selectedPaths = emptySet()) }
        _uiState.update { it.copy(clipboard = ClipboardState.FsItems(mode, paths)) }
        toast(if (mode == ClipboardMode.Copy) s.toastCopiedSwipe(paths.size) else s.toastCutSwipe(paths.size))
    }

    fun copyArchiveEntriesToClipboard(
        indices: List<Int>,
        flatExtract: Boolean,
        paneIndex: Int = _uiState.value.activePaneIndex,
    ) {
        val viewer = pane(paneIndex).archiveViewer ?: return
        val distinct = indices.distinct()
        if (distinct.isEmpty()) return
        val archiveName = File(viewer.archivePath).name
        updatePane(paneIndex) { p ->
            p.copy(archiveViewer = p.archiveViewer?.copy(selectedIndices = emptySet()))
        }
        _uiState.update {
            it.copy(
                clipboard = ClipboardState.ArchiveEntries(
                    archivePath = viewer.archivePath,
                    archiveName = archiveName,
                    indices = distinct,
                    itemCount = distinct.size,
                    flatExtract = flatExtract,
                    password = viewer.activePassword,
                    keyFingerprint = viewer.activeKeyFingerprint,
                )
            )
        }
        toast(s.toastCopiedFromArchive(archiveName, distinct.size))
    }

    fun clearClipboard() {
        _uiState.update { it.copy(clipboard = null) }
    }

    fun pasteClipboardHere(paneIndex: Int = _uiState.value.activePaneIndex) {
        val clip = _uiState.value.clipboard ?: return
        val idx = paneIndex.coerceIn(0, 1)
        val targetPane = pane(idx)

        val openArchive = targetPane.archiveViewer
        if (openArchive != null) {
            if (clip is ClipboardState.FsItems && openArchive.listing.probe.isAura) {
                appendFilesToCurrentAura(clip.paths, paneIndex = idx)
                if (clip.mode == ClipboardMode.Move) {
                    _uiState.update { it.copy(clipboard = null) }
                }
            } else {
                toast(s.toastPasteTargetHint)
            }
            return
        }

        val dest = targetPane.currentPath
        when (clip) {
            is ClipboardState.FsItems -> {
                viewModelScope.launch {
                    val res = if (clip.mode == ClipboardMode.Copy) {
                        repo.copyPaths(clip.paths, dest)
                    } else {
                        repo.movePaths(clip.paths, dest)
                    }
                    res.onSuccess { batch ->
                        _uiState.update { it.copy(clipboard = null) }
                        toast(s.toastProcessedFiles(batch.processed, batch.errors.size))
                        loadDirectory(dest, idx)
                        val otherIdx = if (idx == 0) 1 else 0
                        if (pane(otherIdx).archiveViewer == null) {
                            loadDirectory(pane(otherIdx).currentPath, otherIdx)
                        }
                        refreshDashboard()
                    }.onFailure { err ->
                        toast(err.message ?: s.errTransfer)
                    }
                }
            }

            is ClipboardState.ArchiveEntries -> {
                viewModelScope.launch {
                    repo.extractArchive(
                        ExtractRequest(
                            path = clip.archivePath,
                            outputDir = dest,
                            selectedIndices = clip.indices,
                            flat = clip.flatExtract,
                            password = clip.password,
                            keyFingerprint = clip.keyFingerprint,
                        )
                    ).onSuccess { res ->
                        _uiState.update { it.copy(clipboard = null) }
                        toast(s.toastExtractedCount(clip.itemCount, File(dest).name, res.elapsedMs))
                        loadDirectory(dest, idx)
                        refreshDashboard()
                    }.onFailure { err ->
                        toast(err.message ?: s.errExtractClipboard)
                    }
                }
            }
        }
    }

    fun createFolder(name: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        val trimmed = name.trim()
        if (trimmed.isEmpty()) return
        val dir = pane(paneIndex).currentPath
        val target = File(dir, trimmed).absolutePath
        viewModelScope.launch {
            repo.createDir(target)
                .onSuccess {
                    toast(s.toastFolderCreated(trimmed))
                    refreshBothPanesIfMatching(dir)
                }
                .onFailure { toast(it.message ?: s.errCreateFolder) }
        }
    }

    fun createTextFile(name: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        val trimmed = name.trim()
        if (trimmed.isEmpty()) return
        val dir = pane(paneIndex).currentPath
        val target = File(dir, trimmed)
        viewModelScope.launch {
            runCatching {
                if (target.exists()) error(s.errFileExists(trimmed))
                target.writeText("", Charsets.UTF_8)
            }.onSuccess {
                refreshBothPanesIfMatching(dir)
                _uiState.update { it.copy(builtInViewer = BuiltInViewer.TextEditor(target.absolutePath, readOnly = false)) }
            }.onFailure { err ->
                toast(err.message ?: s.errCreateFile)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Built-in Viewers & Text Editor
    // -----------------------------------------------------------------------

    fun openFileSmart(entry: FsEntry, paneIndex: Int = _uiState.value.activePaneIndex): Boolean {
        if (entry.isDir) return false
        val ext = entry.extension.lowercase()
        val p = pane(paneIndex)
        val siblings = p.searchResults ?: p.dirListing?.entries.orEmpty()

        return when {
            ext in BUILTIN_IMAGE_EXTS -> {
                val imgs = siblings.filter { !it.isDir && it.extension.lowercase() in BUILTIN_IMAGE_EXTS }.map { it.path }
                val list = if (imgs.contains(entry.path)) imgs else listOf(entry.path)
                val idx = list.indexOf(entry.path).coerceAtLeast(0)
                _uiState.update { it.copy(builtInViewer = BuiltInViewer.ImageGallery(list, idx)) }
                true
            }
            ext in BUILTIN_AUDIO_EXTS -> {
                val tracks = siblings.filter { !it.isDir && it.extension.lowercase() in BUILTIN_AUDIO_EXTS }.map { it.path }
                val list = if (tracks.contains(entry.path)) tracks else listOf(entry.path)
                val idx = list.indexOf(entry.path).coerceAtLeast(0)
                _uiState.update { it.copy(builtInViewer = BuiltInViewer.AudioPlayer(list, idx)) }
                true
            }
            ext in BUILTIN_VIDEO_EXTS -> {
                _uiState.update { it.copy(builtInViewer = BuiltInViewer.VideoPlayer(entry.path)) }
                true
            }
            ext in BUILTIN_TEXT_EXTS -> {
                _uiState.update { it.copy(builtInViewer = BuiltInViewer.TextEditor(entry.path, readOnly = false)) }
                true
            }
            else -> false
        }
    }

    fun openAsText(path: String, readOnly: Boolean = false) {
        _uiState.update { it.copy(builtInViewer = BuiltInViewer.TextEditor(path, readOnly = readOnly)) }
    }

    fun closeBuiltInViewer() {
        _uiState.update { it.copy(builtInViewer = null) }
    }

    fun notifyMessage(msg: String) {
        toast(msg)
    }

    fun renameFile(entry: FsEntry, newName: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        val trimmed = newName.trim()
        if (trimmed.isEmpty() || trimmed == entry.name) return
        val parent = File(entry.path).parent ?: return
        val to = File(parent, trimmed).absolutePath
        viewModelScope.launch {
            repo.renamePath(entry.path, to)
                .onSuccess {
                    toast(s.toastRenamed(trimmed))
                    refreshBothPanesIfMatching(parent)
                }
                .onFailure { toast(it.message ?: s.errRename) }
        }
    }

    fun deleteFiles(paths: List<String>, paneIndex: Int = _uiState.value.activePaneIndex) {
        if (paths.isEmpty()) return
        val dir = pane(paneIndex).currentPath
        viewModelScope.launch {
            repo.deletePaths(paths)
                .onSuccess { res ->
                    toast(s.toastDeleted(res.processed, res.errors.size))
                    refreshBothPanesIfMatching(dir)
                    refreshDashboard()
                }
                .onFailure { toast(it.message ?: s.errDelete) }
        }
    }

    fun inspectFileDetails(path: String) {
        viewModelScope.launch {
            repo.fileDetails(path, computeBlake3 = true)
                .onSuccess { details -> _uiState.update { it.copy(inspectedDetails = details) } }
                .onFailure { toast(it.message ?: s.errReadDetails) }
        }
    }

    fun dismissFileDetails() {
        _uiState.update { it.copy(inspectedDetails = null) }
    }

    // -----------------------------------------------------------------------
    // Archive Viewer & Editing (Embedded per Pane)
    // -----------------------------------------------------------------------

    fun openArchive(
        path: String,
        password: String? = null,
        keyFingerprint: String? = null,
        rememberPassword: Boolean = false,
        paneIndex: Int = _uiState.value.activePaneIndex,
    ) {
        val idx = paneIndex.coerceIn(0, 1)
        viewModelScope.launch {
            val probe = repo.probeArchive(path).getOrElse { err ->
                toast(err.message ?: s.errOpenArchive)
                return@launch
            }
            if (probe.encrypted && !probe.canAutoUnlock && password.isNullOrEmpty() && keyFingerprint.isNullOrEmpty()) {
                _uiState.update { it.copy(pendingArchiveAuth = PendingArchiveAuth(path, probe, idx)) }
                return@launch
            }
            repo.listArchive(path, password, keyFingerprint)
                .onSuccess { listing ->
                    if (rememberPassword && !password.isNullOrEmpty() && _uiState.value.vaultStatus?.unlocked == true) {
                        repo.vaultRememberPassword(path, password)
                        refreshVaultStatus()
                    }
                    _uiState.update {
                        it.copy(
                            activeTab = MainTab.Files,
                            activePaneIndex = idx,
                            pendingArchiveAuth = null,
                        )
                    }
                    updatePane(idx) {
                        it.copy(
                            archiveViewer = ArchiveViewerState(
                                archivePath = path,
                                listing = listing,
                                activePassword = password,
                                activeKeyFingerprint = keyFingerprint ?: probe.vaultBoundKeyFingerprint,
                            )
                        )
                    }
                }
                .onFailure { err ->
                    if (probe.encrypted) {
                        _uiState.update {
                            it.copy(
                                pendingArchiveAuth = PendingArchiveAuth(
                                    archivePath = path,
                                    probe = probe,
                                    paneIndex = idx,
                                    errorMessage = err.message ?: s.errWrongAuth,
                                )
                            )
                        }
                    } else {
                        toast(err.message ?: s.errReadArchive)
                    }
                }
        }
    }

    fun quickExtractArchive(archivePath: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        viewModelScope.launch {
            val probe = repo.probeArchive(archivePath).getOrElse { err ->
                toast(err.message ?: s.errCheckArchive)
                return@launch
            }
            if (probe.encrypted && !probe.canAutoUnlock) {
                openArchive(archivePath, paneIndex = paneIndex)
                return@launch
            }
            val file = File(archivePath)
            val parent = file.parent ?: pane(paneIndex).currentPath
            val stem = file.nameWithoutExtension.ifBlank { "extracted" }
            val dest = File(parent, stem).absolutePath
            repo.extractArchive(ExtractRequest(path = archivePath, outputDir = dest))
                .onSuccess { res ->
                    toast(s.toastQuickExtracted(stem, res.elapsedMs))
                    refreshBothPanesIfMatching(parent)
                }
                .onFailure { err ->
                    toast(err.message ?: s.errExtract)
                }
        }
    }

    fun dismissPendingArchiveAuth() {
        _uiState.update { it.copy(pendingArchiveAuth = null) }
    }

    fun closeArchiveViewer(paneIndex: Int = _uiState.value.activePaneIndex) {
        updatePane(paneIndex) { it.copy(archiveViewer = null) }
    }

    fun setArchiveVirtualDir(dir: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        updatePane(paneIndex) { p ->
            p.copy(
                archiveViewer = p.archiveViewer?.copy(
                    currentVirtualDir = dir,
                    selectedIndices = emptySet(),
                )
            )
        }
    }

    fun setArchiveSearch(query: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        updatePane(paneIndex) { p ->
            p.copy(archiveViewer = p.archiveViewer?.copy(searchQuery = query))
        }
    }

    fun toggleArchiveEntrySelection(index: Int, paneIndex: Int = _uiState.value.activePaneIndex) {
        updatePane(paneIndex) { p ->
            val v = p.archiveViewer ?: return@updatePane p
            val next = v.selectedIndices.toMutableSet()
            if (!next.add(index)) next.remove(index)
            p.copy(archiveViewer = v.copy(selectedIndices = next))
        }
    }

    fun toggleArchiveIndicesSelection(indices: List<Int>, paneIndex: Int = _uiState.value.activePaneIndex) {
        if (indices.isEmpty()) return
        updatePane(paneIndex) { p ->
            val v = p.archiveViewer ?: return@updatePane p
            val next = v.selectedIndices.toMutableSet()
            val allPresent = indices.all { next.contains(it) }
            if (allPresent) next.removeAll(indices.toSet()) else next.addAll(indices)
            p.copy(archiveViewer = v.copy(selectedIndices = next))
        }
    }

    fun selectAllArchiveEntries(indices: List<Int>, paneIndex: Int = _uiState.value.activePaneIndex) {
        updatePane(paneIndex) { p ->
            val v = p.archiveViewer ?: return@updatePane p
            p.copy(archiveViewer = v.copy(selectedIndices = indices.toSet()))
        }
    }

    fun clearArchiveSelection(paneIndex: Int = _uiState.value.activePaneIndex) {
        updatePane(paneIndex) { p ->
            p.copy(archiveViewer = p.archiveViewer?.copy(selectedIndices = emptySet()))
        }
    }

    fun extractArchiveEntries(
        outputDir: String,
        indices: List<Int> = emptyList(),
        flat: Boolean = false,
        rememberPassword: Boolean = false,
        paneIndex: Int = _uiState.value.activePaneIndex,
    ) {
        val viewer = pane(paneIndex).archiveViewer ?: return
        viewModelScope.launch {
            repo.extractArchive(
                ExtractRequest(
                    path = viewer.archivePath,
                    outputDir = outputDir,
                    selectedIndices = indices,
                    flat = flat,
                    password = viewer.activePassword,
                    keyFingerprint = viewer.activeKeyFingerprint,
                    rememberPassword = rememberPassword,
                )
            ).onSuccess { res ->
                val count = if (indices.isNotEmpty()) indices.size else viewer.listing.totalFiles
                toast(s.toastExtractedCount(count, File(res.outputDir).name, res.elapsedMs))
                refreshBothPanesIfMatching(res.outputDir)
                File(res.outputDir).parent?.let { refreshBothPanesIfMatching(it) }
            }.onFailure { err ->
                toast(err.message ?: s.errExtract)
            }
        }
    }

    fun extractAndOpenSingleEntry(
        entry: ArchiveEntryItem,
        paneIndex: Int = _uiState.value.activePaneIndex,
    ) {
        val viewer = pane(paneIndex).archiveViewer ?: return
        if (entry.isDir) return
        val previewDir = File(app.cacheDir, "archive_preview/${System.currentTimeMillis()}")
        viewModelScope.launch {
            repo.extractArchive(
                ExtractRequest(
                    path = viewer.archivePath,
                    outputDir = previewDir.absolutePath,
                    selectedIndices = listOf(entry.index),
                    flat = true,
                    password = viewer.activePassword,
                    keyFingerprint = viewer.activeKeyFingerprint,
                )
            ).onSuccess {
                val extracted = File(previewDir, entry.name)
                val target = if (extracted.exists()) extracted else previewDir.listFiles()?.firstOrNull()
                if (target != null && target.exists()) {
                    val ext = target.extension.lowercase()
                    when {
                        ext in BUILTIN_IMAGE_EXTS ->
                            _uiState.update { it.copy(builtInViewer = BuiltInViewer.ImageGallery(listOf(target.absolutePath), 0)) }
                        ext in BUILTIN_AUDIO_EXTS ->
                            _uiState.update { it.copy(builtInViewer = BuiltInViewer.AudioPlayer(listOf(target.absolutePath), 0)) }
                        ext in BUILTIN_VIDEO_EXTS ->
                            _uiState.update { it.copy(builtInViewer = BuiltInViewer.VideoPlayer(target.absolutePath)) }
                        ext in BUILTIN_TEXT_EXTS ->
                            _uiState.update { it.copy(builtInViewer = BuiltInViewer.TextEditor(target.absolutePath, readOnly = true)) }
                        else -> _openPreviewFile.tryEmit(target.absolutePath)
                    }
                } else {
                    toast(s.errPreviewNotFound)
                }
            }.onFailure { err ->
                toast(err.message ?: s.errOpenFromArchive)
            }
        }
    }

    fun verifyCurrentArchive(paneIndex: Int = _uiState.value.activePaneIndex) {
        val viewer = pane(paneIndex).archiveViewer ?: return
        viewModelScope.launch {
            repo.testArchive(
                path = viewer.archivePath,
                password = viewer.activePassword,
                keyFingerprint = viewer.activeKeyFingerprint,
            ).onSuccess { res ->
                updatePane(paneIndex) { p ->
                    p.copy(archiveViewer = p.archiveViewer?.copy(lastVerifyResult = res))
                }
                toast("${res.message} (${s.msShort(res.elapsedMs)})")
            }.onFailure { err ->
                toast(s.errIntegrityPrefix(err.message ?: ""))
            }
        }
    }

    fun deleteEntriesFromAura(entryPaths: List<String>, paneIndex: Int = _uiState.value.activePaneIndex) {
        val viewer = pane(paneIndex).archiveViewer ?: return
        if (!viewer.listing.probe.isAura || entryPaths.isEmpty()) return
        viewModelScope.launch {
            repo.appendAura(
                AppendAuraRequest(
                    path = viewer.archivePath,
                    removeNames = entryPaths,
                    level = _uiState.value.defaultLevel,
                    method = "hybr",
                    password = viewer.activePassword,
                    keyFingerprint = viewer.activeKeyFingerprint,
                )
            ).onSuccess { updated ->
                updatePane(paneIndex) { p ->
                    p.copy(
                        archiveViewer = p.archiveViewer?.copy(
                            listing = updated,
                            selectedIndices = emptySet(),
                        )
                    )
                }
                toast(s.toastTombstonesMarked(entryPaths.size))
            }.onFailure { err ->
                toast(err.message ?: s.errDeleteFromAura)
            }
        }
    }

    fun appendFilesToCurrentAura(filePaths: List<String>, paneIndex: Int = _uiState.value.activePaneIndex) {
        val viewer = pane(paneIndex).archiveViewer ?: return
        if (!viewer.listing.probe.isAura || filePaths.isEmpty()) return
        viewModelScope.launch {
            repo.appendAura(
                AppendAuraRequest(
                    path = viewer.archivePath,
                    addFiles = filePaths,
                    level = _uiState.value.defaultLevel,
                    method = "hybr",
                    password = viewer.activePassword,
                    keyFingerprint = viewer.activeKeyFingerprint,
                )
            ).onSuccess { updated ->
                updatePane(paneIndex) { p ->
                    p.copy(archiveViewer = p.archiveViewer?.copy(listing = updated))
                }
                toast(s.toastAddedToAura(filePaths.size))
            }.onFailure { err ->
                toast(err.message ?: s.errAddToAura)
            }
        }
    }

    fun renameAuraEntry(oldName: String, newName: String, paneIndex: Int = _uiState.value.activePaneIndex) {
        val viewer = pane(paneIndex).archiveViewer ?: return
        viewModelScope.launch {
            repo.renameAuraEntry(
                RenameAuraEntryRequest(
                    path = viewer.archivePath,
                    oldName = oldName,
                    newName = newName,
                    password = viewer.activePassword,
                    keyFingerprint = viewer.activeKeyFingerprint,
                )
            ).onSuccess { updated ->
                updatePane(paneIndex) { p ->
                    p.copy(archiveViewer = p.archiveViewer?.copy(listing = updated))
                }
                toast(s.toastEntryRenamed)
            }.onFailure { err ->
                toast(err.message ?: s.errRenameEntry)
            }
        }
    }

    fun gcCurrentAura(paneIndex: Int = _uiState.value.activePaneIndex) {
        val viewer = pane(paneIndex).archiveViewer ?: return
        viewModelScope.launch {
            repo.gcAura(
                GcAuraRequest(
                    path = viewer.archivePath,
                    level = _uiState.value.defaultLevel,
                    method = "hybr",
                    password = viewer.activePassword,
                    keyFingerprint = viewer.activeKeyFingerprint,
                )
            ).onSuccess { res ->
                toast(s.toastGcDone(AuraFormatters.formatBytes(res.savedBytes)))
                openArchive(viewer.archivePath, viewer.activePassword, viewer.activeKeyFingerprint, paneIndex = paneIndex)
            }.onFailure { err ->
                toast(err.message ?: s.errGc)
            }
        }
    }

    fun joinCurrentAuraVolumes(paneIndex: Int = _uiState.value.activePaneIndex) {
        val viewer = pane(paneIndex).archiveViewer ?: return
        val src = File(viewer.archivePath)
        val out = File(src.parentFile, "${src.nameWithoutExtension}_joined.aura").absolutePath
        viewModelScope.launch {
            repo.joinAuraVolumes(viewer.archivePath, out)
                .onSuccess { joined ->
                    toast(s.toastVolumesJoined(joined))
                    src.parent?.let { refreshBothPanesIfMatching(it) }
                }
                .onFailure { err -> toast(err.message ?: s.errJoinVolumes) }
        }
    }

    // -----------------------------------------------------------------------
    // Compress Creator
    // -----------------------------------------------------------------------

    fun startCompressDraft(sources: List<String>, paneIndex: Int = _uiState.value.activePaneIndex) {
        if (sources.isEmpty()) return
        val first = File(sources.first())
        val outDir = first.parent ?: pane(paneIndex).currentPath
        val baseName = if (sources.size == 1) first.nameWithoutExtension.ifBlank { first.name } else "AuraArchive"
        val st = _uiState.value
        updatePane(paneIndex) { it.copy(selectedPaths = emptySet()) }
        _uiState.update {
            it.copy(
                compressDraft = CompressDraft(
                    sources = sources,
                    outputDir = outDir,
                    outputName = baseName,
                    format = st.defaultFormat,
                    level = st.defaultLevel,
                    selectedKeyFingerprint = st.vaultStatus?.defaultFingerprint,
                ),
            )
        }
    }

    fun updateCompressDraft(transform: (CompressDraft) -> CompressDraft) {
        _uiState.update { state ->
            val draft = state.compressDraft ?: return@update state
            state.copy(compressDraft = transform(draft))
        }
    }

    fun addSourcesToCompressDraft(paths: List<String>) {
        if (paths.isEmpty()) return
        updateCompressDraft { d ->
            d.copy(sources = (d.sources + paths).distinct())
        }
    }

    fun dismissCompressDraft() {
        _uiState.update { it.copy(compressDraft = null) }
    }

    fun executeCompress() {
        val draft = _uiState.value.compressDraft ?: return
        val cleanName = draft.outputName.trim().ifBlank { "archive" }
        val ext = draft.format
        val finalName = if (cleanName.endsWith(".$ext", ignoreCase = true)) cleanName else "$cleanName.$ext"
        val outPath = File(draft.outputDir, finalName).absolutePath

        viewModelScope.launch {
            repo.compressArchive(
                CompressRequest(
                    sources = draft.sources,
                    outputPath = outPath,
                    format = draft.format,
                    level = draft.level,
                    method = draft.method,
                    dedup = draft.dedup,
                    volumeSizeMb = draft.volumeSizeMb,
                    authMode = draft.authMode,
                    password = draft.password.ifBlank { null },
                    keyFingerprint = draft.selectedKeyFingerprint,
                    rememberInVault = draft.rememberInVault,
                )
            ).onSuccess { res ->
                _uiState.update { it.copy(compressDraft = null) }
                toast(s.toastArchiveCreated(File(res.outputPath).name, res.volumePaths.size, res.elapsedMs))
                refreshBothPanesIfMatching(draft.outputDir)
                refreshVaultStatus()
                refreshDashboard()
            }.onFailure { err ->
                toast(err.message ?: s.errCreateArchive)
            }
        }
    }

    // -----------------------------------------------------------------------
    // ML-KEM-768 Key & Password Vault
    // -----------------------------------------------------------------------

    fun refreshVaultStatus() {
        viewModelScope.launch {
            repo.vaultStatus().onSuccess { status ->
                _uiState.update { it.copy(vaultStatus = status) }
                if (status.unlocked) {
                    val keys = repo.vaultListKeys().getOrDefault(emptyList())
                    val bindings = repo.vaultListBindings().getOrDefault(emptyList())
                    val passwords = repo.vaultListPasswords().getOrDefault(emptyList())
                    _uiState.update {
                        it.copy(
                            vaultKeys = keys,
                            vaultBindings = bindings,
                            vaultPasswords = passwords,
                        )
                    }
                } else {
                    _uiState.update {
                        it.copy(
                            vaultKeys = emptyList(),
                            vaultBindings = emptyList(),
                            vaultPasswords = emptyList(),
                        )
                    }
                }
            }
        }
    }

    fun createVault(masterPassword: String) {
        viewModelScope.launch {
            _uiState.update { it.copy(vaultBusy = true) }
            repo.vaultCreate(masterPassword)
                .onSuccess {
                    _uiState.update { it.copy(vaultBusy = false) }
                    toast(s.toastVaultCreated)
                    refreshVaultStatus()
                }
                .onFailure { err ->
                    _uiState.update { it.copy(vaultBusy = false) }
                    toast(err.message ?: s.errCreateVault)
                }
        }
    }

    fun unlockVault(masterPassword: String) {
        viewModelScope.launch {
            _uiState.update { it.copy(vaultBusy = true) }
            repo.vaultUnlock(masterPassword)
                .onSuccess {
                    _uiState.update { it.copy(vaultBusy = false) }
                    toast(s.toastVaultUnlocked)
                    refreshVaultStatus()
                }
                .onFailure { err ->
                    _uiState.update { it.copy(vaultBusy = false) }
                    toast(err.message ?: s.errWrongMasterPw)
                }
        }
    }

    fun lockVault() {
        viewModelScope.launch {
            repo.vaultLock()
            toast(s.toastVaultLocked)
            refreshVaultStatus()
        }
    }

    fun changeVaultMasterPassword(newPassword: String) {
        if (newPassword.isBlank()) return
        viewModelScope.launch {
            _uiState.update { it.copy(vaultBusy = true) }
            repo.vaultChangeMasterPassword(newPassword)
                .onSuccess {
                    _uiState.update { it.copy(vaultBusy = false) }
                    toast(s.toastMasterPwUpdated)
                }
                .onFailure { err ->
                    _uiState.update { it.copy(vaultBusy = false) }
                    toast(err.message ?: s.errChangeMasterPw)
                }
        }
    }

    fun exportKeypairToDownloads(fingerprint: String) {
        viewModelScope.launch {
            val dl = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
            val outPath = File(dl, "aura_${fingerprint.take(8)}.key").absolutePath
            repo.vaultExportKeypair(fingerprint, outPath)
                .onSuccess { saved ->
                    toast(s.toastKeypairSaved(saved))
                }
                .onFailure { err ->
                    toast(err.message ?: s.errExportKey)
                }
        }
    }

    fun generateMlKemKeypair(label: String, notes: String, setDefault: Boolean) {
        viewModelScope.launch {
            repo.vaultGenerateKeypair(label, notes, setDefault)
                .onSuccess { card ->
                    toast(s.toastKeypairCreated(card.label))
                    refreshVaultStatus()
                }
                .onFailure { toast(it.message ?: s.errGenerateKey) }
        }
    }

    fun importPublicKeyB64(label: String, b64: String, notes: String) {
        viewModelScope.launch {
            repo.vaultImportPublicKeyB64(label, b64, notes)
                .onSuccess { card ->
                    toast(s.toastPubKeyImported(card.label))
                    refreshVaultStatus()
                }
                .onFailure { toast(it.message ?: s.errImportKey) }
        }
    }

    fun importKeyFile(path: String, label: String, setDefault: Boolean) {
        viewModelScope.launch {
            repo.vaultImportKeyFile(path, label, setDefault)
                .onSuccess { card ->
                    toast(s.toastKeyImported(card.label))
                    refreshVaultStatus()
                }
                .onFailure { toast(it.message ?: s.errImportKeyFile) }
        }
    }

    fun setDefaultKey(fingerprint: String) {
        viewModelScope.launch {
            repo.vaultSetDefaultKey(fingerprint)
                .onSuccess {
                    toast(s.toastDefaultKeyUpdated)
                    refreshVaultStatus()
                }
                .onFailure { toast(it.message ?: "Error") }
        }
    }

    fun exportPublicKey(fingerprint: String, saveToDownloads: Boolean = false) {
        viewModelScope.launch {
            val outPath = if (saveToDownloads) {
                val dl = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
                File(dl, "aura_${fingerprint.take(8)}.pub").absolutePath
            } else null
            repo.vaultExportPublicKey(fingerprint, outPath)
                .onSuccess { exported ->
                    _uiState.update { it.copy(exportedPublicKey = exported) }
                    if (outPath != null) toast(s.toastPubKeySaved(outPath))
                }
                .onFailure { toast(it.message ?: s.errExportPubKey) }
        }
    }

    fun dismissExportedPublicKey() {
        _uiState.update { it.copy(exportedPublicKey = null) }
    }

    fun removeVaultKey(fingerprint: String) {
        viewModelScope.launch {
            repo.vaultRemoveKey(fingerprint)
                .onSuccess { detached ->
                    toast(s.toastKeyRemoved(detached))
                    refreshVaultStatus()
                }
                .onFailure { toast(it.message ?: s.errRemoveKey) }
        }
    }

    fun removeSavedPassword(index: Int) {
        viewModelScope.launch {
            repo.vaultRemovePassword(index)
                .onSuccess {
                    toast(s.toastPasswordRemoved)
                    refreshVaultStatus()
                }
        }
    }

    fun clearSavedPasswords() {
        viewModelScope.launch {
            repo.vaultClearPasswords()
                .onSuccess { count ->
                    toast(s.toastPasswordsCleared(count))
                    refreshVaultStatus()
                }
        }
    }

    // -----------------------------------------------------------------------
    // HYBR Codec Lab
    // -----------------------------------------------------------------------

    fun probeFileInCodecLab(path: String, level: Int = 5) {
        _uiState.update { it.copy(activeTab = MainTab.Lab, inspectedDetails = null) }
        viewModelScope.launch {
            repo.probeFileHybr(path, level = level)
                .onSuccess { result ->
                    _uiState.update { it.copy(lastHybrProbe = result) }
                    toast(s.toastHybrDone(result.ratioPercent))
                }
                .onFailure { err ->
                    toast(err.message ?: s.errHybrProbe)
                }
        }
    }

    companion object {
        private val BUILTIN_IMAGE_EXTS = setOf(
            "jpg", "jpeg", "png", "webp", "gif", "bmp", "heic", "heif", "ico"
        )
        private val BUILTIN_AUDIO_EXTS = setOf(
            "mp3", "flac", "ogg", "opus", "wav", "aac", "m4a", "alac"
        )
        private val BUILTIN_VIDEO_EXTS = setOf(
            "mp4", "mkv", "webm", "mov", "3gp", "m4v", "avi"
        )
        private val BUILTIN_TEXT_EXTS = setOf(
            "txt", "md", "markdown", "log", "csv", "json", "xml", "yaml", "yml",
            "toml", "ini", "cfg", "conf", "properties", "env", "gitignore",
            "rs", "kt", "kts", "java", "c", "h", "cpp", "hpp", "py", "js", "ts",
            "tsx", "jsx", "html", "htm", "css", "scss", "sql", "sh", "bash", "gradle",
            "bat", "ps1", "srt", "vtt",
        )
    }
}
