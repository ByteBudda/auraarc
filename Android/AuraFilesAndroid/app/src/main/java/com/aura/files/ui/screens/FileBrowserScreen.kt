package com.aura.files.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.ArrowBack
import androidx.compose.material.icons.automirrored.rounded.NoteAdd
import androidx.compose.material.icons.automirrored.rounded.Sort
import androidx.compose.material.icons.automirrored.rounded.ViewList
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.nativecore.FsEntry
import com.aura.files.ui.components.*
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.state.BrowserPaneState
import com.aura.files.ui.state.ClipboardMode
import com.aura.files.ui.state.ClipboardState
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors
import java.io.File

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FileBrowserScreen(
    pane: BrowserPaneState,
    rootStoragePath: String,
    clipboard: ClipboardState?,
    onOpenDir: (String) -> Unit,
    onNavigateUp: () -> Unit,
    onOpenArchive: (String) -> Unit,
    onQuickExtractArchive: (String) -> Unit,
    onImportKeyFile: (String) -> Unit,
    onOpenExternalFile: (FsEntry) -> Unit,
    onOpenFileSmart: (FsEntry) -> Unit,
    onOpenAsText: (String) -> Unit,
    onShareFile: (FsEntry) -> Unit,
    onSearch: (String) -> Unit,
    onSortChange: (String, Boolean) -> Unit,
    onToggleHidden: () -> Unit,
    onToggleGridMode: () -> Unit,
    onToggleSelect: (String) -> Unit,
    onSelectAll: () -> Unit,
    onClearSelection: () -> Unit,
    onCopyPaths: (List<String>) -> Unit,
    onMovePaths: (List<String>) -> Unit,
    onPasteClipboard: () -> Unit,
    onClearClipboard: () -> Unit,
    onCreateFolder: (String) -> Unit,
    onCreateTextFile: (String) -> Unit,
    onRenameEntry: (FsEntry, String) -> Unit,
    onDeletePaths: (List<String>) -> Unit,
    onCompressPaths: (List<String>) -> Unit,
    onInspectDetails: (String) -> Unit,
    onProbeHybr: (String) -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val selectionMode = pane.selectedPaths.isNotEmpty()
    val visibleEntries = pane.searchResults ?: pane.dirListing?.entries.orEmpty()

    var showSearchBar by remember { mutableStateOf(false) }
    var showSortMenu by remember { mutableStateOf(false) }
    var showNewFolderDialog by remember { mutableStateOf(false) }
    var showNewFileDialog by remember { mutableStateOf(false) }
    var showCreateMenu by remember { mutableStateOf(false) }
    var renamingEntry by remember { mutableStateOf<FsEntry?>(null) }
    var pendingDeletePaths by remember { mutableStateOf<List<String>?>(null) }
    var menuEntry by remember { mutableStateOf<FsEntry?>(null) }

    val segments = remember(pane.currentPath, rootStoragePath, s.storage) {
        buildBreadcrumbs(pane.currentPath, rootStoragePath, s.storage)
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(aura.bg),
    ) {
        Column(modifier = Modifier.fillMaxSize()) {
            // Clean compact toolbar (no heavy chrome)
            if (selectionMode) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(aura.accentWash)
                        .padding(horizontal = 6.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    IconButton(onClick = onClearSelection) {
                        Icon(Icons.Rounded.Close, s.clearSelection, tint = aura.accentText)
                    }
                    Text(
                        text = "${pane.selectedPaths.size}",
                        color = aura.accentText,
                        style = MaterialTheme.typography.titleLarge,
                        modifier = Modifier.weight(1f),
                    )
                    IconButton(onClick = onSelectAll) {
                        Icon(Icons.Rounded.SelectAll, s.selectAll, tint = aura.accentText)
                    }
                    IconButton(onClick = { onCopyPaths(pane.selectedPaths.toList()) }) {
                        Icon(Icons.Rounded.ContentCopy, s.copy, tint = aura.accentText)
                    }
                    IconButton(onClick = { onMovePaths(pane.selectedPaths.toList()) }) {
                        Icon(Icons.Rounded.ContentCut, s.move, tint = aura.accentText)
                    }
                    IconButton(onClick = { onCompressPaths(pane.selectedPaths.toList()) }) {
                        Icon(Icons.Rounded.Inventory2, s.compressAction, tint = aura.accentText)
                    }
                    IconButton(onClick = { pendingDeletePaths = pane.selectedPaths.toList() }) {
                        Icon(Icons.Rounded.DeleteOutline, s.delete, tint = aura.bad)
                    }
                }
            } else {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 8.dp, end = 6.dp, top = 2.dp, bottom = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (pane.currentPath != rootStoragePath || pane.searchResults != null) {
                        IconButton(onClick = onNavigateUp, modifier = Modifier.size(38.dp)) {
                            Icon(Icons.AutoMirrored.Rounded.ArrowBack, s.back, tint = aura.text, modifier = Modifier.size(21.dp))
                        }
                    } else {
                        Spacer(Modifier.width(8.dp))
                    }

                    BreadcrumbBar(
                        rootLabel = s.storage,
                        segments = segments,
                        onSelect = onOpenDir,
                        modifier = Modifier.weight(1f),
                    )

                    IconButton(onClick = { showSearchBar = !showSearchBar }, modifier = Modifier.size(38.dp)) {
                        Icon(Icons.Rounded.Search, s.search, tint = aura.sub, modifier = Modifier.size(20.dp))
                    }
                    IconButton(onClick = onToggleGridMode, modifier = Modifier.size(38.dp)) {
                        Icon(
                            imageVector = if (pane.gridMode) Icons.AutoMirrored.Rounded.ViewList else Icons.Rounded.GridView,
                            contentDescription = s.viewModeDesc,
                            tint = aura.sub,
                            modifier = Modifier.size(20.dp),
                        )
                    }
                    Box {
                        IconButton(onClick = { showSortMenu = true }, modifier = Modifier.size(38.dp)) {
                            Icon(Icons.AutoMirrored.Rounded.Sort, s.sort, tint = aura.sub, modifier = Modifier.size(20.dp))
                        }
                        DropdownMenu(expanded = showSortMenu, onDismissRequest = { showSortMenu = false }) {
                            listOf(
                                "name" to s.sortByName,
                                "size" to s.sortBySize,
                                "date" to s.sortByDate,
                                "type" to s.sortByType,
                            ).forEach { (key, label) ->
                                DropdownMenuItem(
                                    text = { Text(label + if (pane.sortBy == key) " ✓" else "") },
                                    onClick = {
                                        showSortMenu = false
                                        val desc = if (pane.sortBy == key) !pane.sortDescending else false
                                        onSortChange(key, desc)
                                    },
                                )
                            }
                            HorizontalDivider()
                            DropdownMenuItem(
                                text = { Text(if (pane.showHidden) s.hideDotFiles else s.showHiddenFiles) },
                                onClick = {
                                    showSortMenu = false
                                    onToggleHidden()
                                },
                            )
                        }
                    }
                }
            }

            if (showSearchBar) {
                OutlinedTextField(
                    value = pane.searchQuery,
                    onValueChange = onSearch,
                    placeholder = { Text(s.searchInFolderHint) },
                    singleLine = true,
                    shape = RoundedCornerShape(14.dp),
                    leadingIcon = { Icon(Icons.Rounded.Search, null, modifier = Modifier.size(19.dp)) },
                    trailingIcon = {
                        if (pane.searchQuery.isNotEmpty()) {
                            IconButton(onClick = { onSearch("") }) {
                                Icon(Icons.Rounded.Clear, null, modifier = Modifier.size(18.dp))
                            }
                        }
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 14.dp, vertical = 4.dp),
                )
            }

            if (pane.browserLoading) {
                LinearProgressIndicator(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(2.dp),
                    color = aura.accent,
                    trackColor = Color.Transparent,
                )
            } else {
                HorizontalDivider(thickness = 0.5.dp, color = aura.line.copy(alpha = 0.7f))
            }

            // Directory content: Clean Edge-to-Edge List OR 3-Column Grid
            if (visibleEntries.isEmpty() && !pane.browserLoading) {
                EmptyStateView(
                    icon = Icons.Rounded.FolderOpen,
                    title = s.emptyFolderTitle,
                    subtitle = s.emptyFolderSubtitle,
                    actionLabel = s.newFolder,
                    onAction = { showNewFolderDialog = true },
                )
            } else if (pane.gridMode) {
                LazyVerticalGrid(
                    columns = GridCells.Fixed(3),
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(start = 12.dp, end = 12.dp, top = 10.dp, bottom = 96.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    items(
                        items = visibleEntries,
                        key = { it.path },
                        contentType = { if (it.isDir) "dir" else "file" },
                    ) { entry ->
                        val isSelected = pane.selectedPaths.contains(entry.path)
                        FileGridTile(
                            entry = entry,
                            selected = isSelected,
                            onClick = {
                                if (selectionMode) {
                                    onToggleSelect(entry.path)
                                } else when {
                                    entry.isDir -> onOpenDir(entry.path)
                                    entry.isArchive -> onOpenArchive(entry.path)
                                    else -> onOpenFileSmart(entry)
                                }
                            },
                            onLongClick = { onToggleSelect(entry.path) },
                        )
                    }
                }
            } else {
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(bottom = 96.dp),
                ) {
                    items(
                        items = visibleEntries,
                        key = { it.path },
                        contentType = { if (it.isDir) "dir" else "file" },
                    ) { entry ->
                        val isSelected = pane.selectedPaths.contains(entry.path)
                        FileListRow(
                            entry = entry,
                            selected = isSelected,
                            selectionMode = selectionMode,
                            onClick = {
                                if (selectionMode) {
                                    onToggleSelect(entry.path)
                                } else when {
                                    entry.isDir -> onOpenDir(entry.path)
                                    entry.isArchive -> onOpenArchive(entry.path)
                                    else -> onOpenFileSmart(entry)
                                }
                            },
                            onLongClick = { onToggleSelect(entry.path) },
                            onMoreClick = { menuEntry = entry },
                        )
                    }
                }
            }
        }

        // Thumb-friendly Floating Clipboard Dock (Solid Explorer style!)
        if (clipboard != null) {
            Surface(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(horizontal = 16.dp, vertical = 14.dp)
                    .fillMaxWidth(),
                shape = RoundedCornerShape(16.dp),
                color = aura.raised,
                shadowElevation = 8.dp,
            ) {
                Row(
                    modifier = Modifier.padding(start = 14.dp, end = 8.dp, top = 8.dp, bottom = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    val (icon, label) = when (clipboard) {
                        is ClipboardState.FsItems -> Pair(
                            if (clipboard.mode == ClipboardMode.Copy) Icons.Rounded.ContentCopy else Icons.Rounded.ContentCut,
                            if (clipboard.mode == ClipboardMode.Copy) s.copyActionLabel(clipboard.paths.size) else s.moveActionLabel(clipboard.paths.size),
                        )
                        is ClipboardState.ArchiveEntries -> Pair(
                            Icons.Rounded.Unarchive,
                            s.fromArchiveClipboard(clipboard.archiveName, clipboard.itemCount),
                        )
                    }
                    Icon(icon, null, tint = aura.accent, modifier = Modifier.size(19.dp))
                    Text(
                        text = label,
                        color = aura.text,
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    IconButton(onClick = onClearClipboard, modifier = Modifier.size(34.dp)) {
                        Icon(Icons.Rounded.Close, s.cancel, tint = aura.muted, modifier = Modifier.size(18.dp))
                    }
                    Button(
                        onClick = onPasteClipboard,
                        shape = RoundedCornerShape(10.dp),
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp),
                    ) {
                        Text(s.paste, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                    }
                }
            }
        } else if (!selectionMode) {
            Box(
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .padding(18.dp),
            ) {
                FloatingActionButton(
                    onClick = { showCreateMenu = true },
                    containerColor = aura.accent,
                    contentColor = Color.White,
                    shape = RoundedCornerShape(16.dp),
                ) {
                    Icon(Icons.Rounded.Add, contentDescription = s.createMenuDesc)
                }
                DropdownMenu(expanded = showCreateMenu, onDismissRequest = { showCreateMenu = false }) {
                    DropdownMenuItem(
                        leadingIcon = { Icon(Icons.Rounded.CreateNewFolder, null) },
                        text = { Text(s.newFolder) },
                        onClick = {
                            showCreateMenu = false
                            showNewFolderDialog = true
                        },
                    )
                    DropdownMenuItem(
                        leadingIcon = { Icon(Icons.AutoMirrored.Rounded.NoteAdd, null) },
                        text = { Text(s.newTextFile) },
                        onClick = {
                            showCreateMenu = false
                            showNewFileDialog = true
                        },
                    )
                }
            }
        }
    }

    // Per-entry action bottom sheet
    menuEntry?.let { entry ->
        ModalBottomSheet(
            onDismissRequest = { menuEntry = null },
            containerColor = aura.panel,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 4.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(entry.name, style = MaterialTheme.typography.titleMedium, color = aura.text)
                Text(
                    if (entry.isDir) s.folder else AuraFormatters.formatBytes(entry.size),
                    fontSize = 12.5.sp,
                    color = aura.sub,
                )
                Spacer(Modifier.height(10.dp))

                if (entry.isArchive) {
                    SheetAction(Icons.Rounded.FolderZip, s.openArchiveAction) {
                        menuEntry = null
                        onOpenArchive(entry.path)
                    }
                    SheetAction(Icons.Rounded.Unarchive, s.quickExtractHereAction) {
                        menuEntry = null
                        onQuickExtractArchive(entry.path)
                    }
                }
                if (!entry.isDir && (entry.extension == "key" || entry.extension == "pub")) {
                    SheetAction(Icons.Rounded.VpnKey, s.importKeyToVaultAction) {
                        menuEntry = null
                        onImportKeyFile(entry.path)
                    }
                }
                SheetAction(Icons.Rounded.ContentCopy, s.copy) {
                    menuEntry = null
                    onCopyPaths(listOf(entry.path))
                }
                SheetAction(Icons.Rounded.ContentCut, s.move) {
                    menuEntry = null
                    onMovePaths(listOf(entry.path))
                }
                SheetAction(Icons.Rounded.Inventory2, s.compressAction) {
                    menuEntry = null
                    onCompressPaths(listOf(entry.path))
                }
                SheetAction(Icons.Rounded.DriveFileRenameOutline, s.rename) {
                    menuEntry = null
                    renamingEntry = entry
                }
                if (!entry.isDir) {
                    SheetAction(Icons.Rounded.EditNote, s.openAsTextAction) {
                        menuEntry = null
                        onOpenAsText(entry.path)
                    }
                    SheetAction(Icons.Rounded.OpenWith, s.openWithExternalAction) {
                        menuEntry = null
                        onOpenExternalFile(entry)
                    }
                    SheetAction(Icons.Rounded.Share, s.share) {
                        menuEntry = null
                        onShareFile(entry)
                    }
                    SheetAction(Icons.Rounded.Science, s.analyzeHybrAction) {
                        menuEntry = null
                        onProbeHybr(entry.path)
                    }
                }
                SheetAction(Icons.Rounded.Info, s.propertiesBlake3Action) {
                    menuEntry = null
                    onInspectDetails(entry.path)
                }
                HorizontalDivider(color = aura.line, thickness = 0.5.dp, modifier = Modifier.padding(vertical = 4.dp))
                SheetAction(Icons.Rounded.DeleteOutline, s.delete, tint = aura.bad) {
                    menuEntry = null
                    pendingDeletePaths = listOf(entry.path)
                }
                Spacer(Modifier.height(22.dp))
            }
        }
    }

    if (showNewFolderDialog) {
        TextInputDialog(
            title = s.newFolder,
            label = s.folderNameLabel,
            confirmText = s.create,
            onDismiss = { showNewFolderDialog = false },
            onConfirm = { name ->
                showNewFolderDialog = false
                onCreateFolder(name)
            },
        )
    }

    if (showNewFileDialog) {
        TextInputDialog(
            title = s.newFileTitle,
            initialValue = "note.txt",
            label = s.fileNameLabel,
            confirmText = s.createAndOpen,
            onDismiss = { showNewFileDialog = false },
            onConfirm = { name ->
                showNewFileDialog = false
                onCreateTextFile(name)
            },
        )
    }

    renamingEntry?.let { entry ->
        TextInputDialog(
            title = s.rename,
            initialValue = entry.name,
            label = s.newNameLabel,
            confirmText = s.save,
            onDismiss = { renamingEntry = null },
            onConfirm = { newName ->
                renamingEntry = null
                onRenameEntry(entry, newName)
            },
        )
    }

    pendingDeletePaths?.let { paths ->
        ConfirmDeleteDialog(
            count = paths.size,
            onDismiss = { pendingDeletePaths = null },
            onConfirm = {
                pendingDeletePaths = null
                onDeletePaths(paths)
            },
        )
    }
}

@Composable
private fun SheetAction(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    tint: Color = LocalAuraColors.current.text,
    onClick: () -> Unit,
) {
    Surface(
        onClick = onClick,
        color = Color.Transparent,
        shape = RoundedCornerShape(10.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Icon(icon, null, tint = tint, modifier = Modifier.size(20.dp))
            Text(label, color = tint, style = MaterialTheme.typography.bodyLarge)
        }
    }
}

private fun buildBreadcrumbs(
    currentPath: String,
    rootPath: String,
    rootLabel: String,
): List<Pair<String, String>> {
    val cleanRoot = rootPath.trimEnd('/')
    val cleanCur = currentPath.trimEnd('/')
    if (!cleanCur.startsWith(cleanRoot)) {
        return listOf(cleanCur to cleanCur)
    }
    val list = mutableListOf(rootLabel to cleanRoot)
    val rel = cleanCur.removePrefix(cleanRoot).trimStart('/')
    if (rel.isNotEmpty()) {
        var acc = cleanRoot
        rel.split('/').forEach { part ->
            if (part.isNotEmpty()) {
                acc = "$acc/$part"
                list.add(part to acc)
            }
        }
    }
    return list
}
