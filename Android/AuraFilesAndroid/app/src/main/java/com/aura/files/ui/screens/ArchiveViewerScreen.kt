package com.aura.files.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.ArrowBack
import androidx.compose.material.icons.automirrored.rounded.MergeType
import androidx.compose.material.icons.automirrored.rounded.NoteAdd
import androidx.compose.material.icons.automirrored.rounded.OpenInNew
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.nativecore.ArchiveEntryItem
import com.aura.files.ui.components.*
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.state.ArchiveViewerState
import com.aura.files.ui.state.ClipboardState
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors
import java.io.File

private data class VirtualNode(
    val displayName: String,
    val fullVirtualPath: String,
    val isFolder: Boolean,
    val entry: ArchiveEntryItem? = null,
    val descendantIndices: List<Int> = emptyList(),
)

private data class PendingExtract(
    val title: String,
    val indices: List<Int>,
    val defaultDir: String,
    val defaultFlat: Boolean,
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ArchiveViewerScreen(
    viewer: ArchiveViewerState,
    defaultExtractRoot: String,
    otherPaneDir: String?,
    clipboard: ClipboardState?,
    onClose: () -> Unit,
    onSetVirtualDir: (String) -> Unit,
    onSetSearch: (String) -> Unit,
    onToggleSelect: (Int) -> Unit,
    onToggleIndicesSelect: (List<Int>) -> Unit,
    onSelectAll: (List<Int>) -> Unit,
    onClearSelection: () -> Unit,
    onCopyEntries: (indices: List<Int>, flatExtract: Boolean) -> Unit,
    onExtractEntries: (outputDir: String, indices: List<Int>, flat: Boolean) -> Unit,
    onOpenSingleEntry: (ArchiveEntryItem) -> Unit,
    onPasteFilesIntoAura: () -> Unit,
    onClearClipboard: () -> Unit,
    onVerify: () -> Unit,
    onPickFilesToAppend: () -> Unit,
    onDeleteAuraEntries: (List<String>) -> Unit,
    onRenameAuraEntry: (oldName: String, newName: String) -> Unit,
    onGcAura: () -> Unit,
    onJoinVolumes: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val probe = viewer.listing.probe
    val archiveFile = remember(viewer.archivePath) { File(viewer.archivePath) }
    val defaultAllDestDir = remember(viewer.archivePath, defaultExtractRoot, otherPaneDir) {
        val stem = archiveFile.nameWithoutExtension.ifBlank { "extracted" }
        val base = otherPaneDir ?: archiveFile.parent ?: defaultExtractRoot
        File(base, stem).absolutePath
    }
    val defaultSingleDestDir = remember(viewer.archivePath, defaultExtractRoot, otherPaneDir) {
        otherPaneDir ?: archiveFile.parent ?: defaultExtractRoot
    }

    var showSearch by remember { mutableStateOf(false) }
    var pendingExtract by remember { mutableStateOf<PendingExtract?>(null) }
    var renameTarget by remember { mutableStateOf<ArchiveEntryItem?>(null) }
    var sheetNode by remember { mutableStateOf<VirtualNode?>(null) }

    val visibleNodes = remember(viewer.listing.entries, viewer.currentVirtualDir, viewer.searchQuery) {
        buildVirtualNodes(viewer.listing.entries, viewer.currentVirtualDir, viewer.searchQuery)
    }

    val allVisibleIndices = remember(visibleNodes) {
        visibleNodes.flatMap { node ->
            if (node.isFolder) node.descendantIndices else listOfNotNull(node.entry?.index)
        }.distinct()
    }

    val selectionMode = viewer.selectedIndices.isNotEmpty()

    val breadcrumbs = remember(viewer.currentVirtualDir, archiveFile.name) {
        val list = mutableListOf(archiveFile.name to "")
        if (viewer.currentVirtualDir.isNotEmpty()) {
            var acc = ""
            viewer.currentVirtualDir.trim('/').split('/').forEach { part ->
                if (part.isNotEmpty()) {
                    acc = if (acc.isEmpty()) part else "$acc/$part"
                    list.add(part to acc)
                }
            }
        }
        list
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(aura.bg),
    ) {
        Column(modifier = Modifier.fillMaxSize()) {
            // Compact top bar (Selection OR Archive Navigation)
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
                        text = "${viewer.selectedIndices.size}",
                        color = aura.accentText,
                        style = MaterialTheme.typography.titleLarge,
                        modifier = Modifier.weight(1f),
                    )
                    IconButton(onClick = { onSelectAll(allVisibleIndices) }) {
                        Icon(Icons.Rounded.SelectAll, s.selectAll, tint = aura.accentText)
                    }
                    IconButton(onClick = {
                        val selList = viewer.selectedIndices.toList()
                        val hasNestedDirs = hasSubdirsInSelection(viewer.listing.entries, viewer.selectedIndices, viewer.currentVirtualDir)
                        onCopyEntries(selList, !hasNestedDirs)
                    }) {
                        Icon(Icons.Rounded.ContentCopy, s.copy, tint = aura.accentText)
                    }
                    IconButton(onClick = {
                        val selList = viewer.selectedIndices.toList()
                        val hasNestedDirs = hasSubdirsInSelection(viewer.listing.entries, viewer.selectedIndices, viewer.currentVirtualDir)
                        pendingExtract = PendingExtract(
                            title = s.extractSelectedTitle(selList.size),
                            indices = selList,
                            defaultDir = defaultSingleDestDir,
                            defaultFlat = !hasNestedDirs,
                        )
                    }) {
                        Icon(Icons.Rounded.Unarchive, s.extractBtn, tint = aura.accentText)
                    }
                    if (probe.isAura) {
                        IconButton(onClick = {
                            val paths = viewer.listing.entries
                                .filter { viewer.selectedIndices.contains(it.index) }
                                .map { it.path }
                            onDeleteAuraEntries(paths)
                        }) {
                            Icon(Icons.Rounded.DeleteOutline, s.delete, tint = aura.bad)
                        }
                    }
                }
            } else {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 8.dp, end = 6.dp, top = 2.dp, bottom = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    IconButton(
                        onClick = {
                            if (viewer.currentVirtualDir.isNotEmpty()) {
                                onSetVirtualDir(viewer.currentVirtualDir.substringBeforeLast('/', ""))
                            } else {
                                onClose()
                            }
                        },
                        modifier = Modifier.size(38.dp),
                    ) {
                        Icon(Icons.AutoMirrored.Rounded.ArrowBack, s.back, tint = aura.text, modifier = Modifier.size(21.dp))
                    }

                    BreadcrumbBar(
                        rootLabel = archiveFile.name,
                        segments = breadcrumbs,
                        onSelect = onSetVirtualDir,
                        modifier = Modifier.weight(1f),
                    )

                    IconButton(onClick = { showSearch = !showSearch }, modifier = Modifier.size(38.dp)) {
                        Icon(Icons.Rounded.Search, s.search, tint = aura.sub, modifier = Modifier.size(20.dp))
                    }
                    IconButton(onClick = onClose, modifier = Modifier.size(38.dp)) {
                        Icon(Icons.Rounded.Close, s.closeArchiveDesc, tint = aura.muted, modifier = Modifier.size(20.dp))
                    }
                }
            }

            // Sleek one-line archive telemetry + action chips strip
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(aura.side)
                    .padding(horizontal = 16.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = s.archiveStatsLine(
                            probe.format.uppercase(),
                            viewer.listing.totalFiles,
                            AuraFormatters.formatBytes(viewer.listing.totalSize),
                            AuraFormatters.formatBytes(viewer.listing.totalPacked),
                            viewer.listing.compressionRatio,
                        ),
                        color = aura.sub,
                        fontSize = 12.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    if (probe.isKem) {
                        Icon(Icons.Rounded.Shield, "ML-KEM-768", tint = aura.good, modifier = Modifier.size(15.dp))
                    } else if (probe.encrypted) {
                        Icon(Icons.Rounded.Lock, s.encryptedDesc, tint = aura.warn, modifier = Modifier.size(15.dp))
                    }
                }

                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    CompactActionChip(
                        icon = Icons.Rounded.Unarchive,
                        label = s.extractAll,
                        primary = true,
                        onClick = {
                            pendingExtract = PendingExtract(
                                title = s.extractAllTitle,
                                indices = emptyList(),
                                defaultDir = defaultAllDestDir,
                                defaultFlat = false,
                            )
                        },
                    )
                    if (allVisibleIndices.isNotEmpty()) {
                        CompactActionChip(
                            icon = Icons.Rounded.ContentCopy,
                            label = s.copy,
                            onClick = {
                                onCopyEntries(
                                    allVisibleIndices,
                                    viewer.currentVirtualDir.isEmpty() && visibleNodes.none { it.isFolder },
                                )
                            },
                        )
                    }
                    CompactActionChip(
                        icon = Icons.Rounded.VerifiedUser,
                        label = s.blake3Test,
                        onClick = onVerify,
                    )
                    if (probe.isAura) {
                        CompactActionChip(
                            icon = Icons.AutoMirrored.Rounded.NoteAdd,
                            label = s.addFiles,
                            onClick = onPickFilesToAppend,
                        )
                    }
                    if (probe.isAura && viewer.listing.tombstonesCount > 0) {
                        CompactActionChip(
                            icon = Icons.Rounded.CleaningServices,
                            label = s.gcShort(viewer.listing.tombstonesCount),
                            onClick = onGcAura,
                        )
                    }
                    if (probe.isAura && probe.isMultivolume) {
                        CompactActionChip(
                            icon = Icons.AutoMirrored.Rounded.MergeType,
                            label = s.joinVolumesShort(probe.volumeCount),
                            onClick = onJoinVolumes,
                        )
                    }
                }

                viewer.lastVerifyResult?.let { vr ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(
                            if (vr.ok) Icons.Rounded.CheckCircle else Icons.Rounded.Error,
                            null,
                            tint = if (vr.ok) aura.good else aura.bad,
                            modifier = Modifier.size(15.dp),
                        )
                        Text(
                            text = "${vr.message} (${s.msShort(vr.elapsedMs)})",
                            color = if (vr.ok) aura.good else aura.bad,
                            fontSize = 12.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }

            if (showSearch) {
                OutlinedTextField(
                    value = viewer.searchQuery,
                    onValueChange = onSetSearch,
                    placeholder = { Text(s.searchInArchiveHint) },
                    singleLine = true,
                    shape = RoundedCornerShape(14.dp),
                    leadingIcon = { Icon(Icons.Rounded.Search, null, modifier = Modifier.size(18.dp)) },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 14.dp, vertical = 6.dp),
                )
            }

            HorizontalDivider(thickness = 0.5.dp, color = aura.line.copy(alpha = 0.7f))

            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(bottom = 96.dp),
            ) {
                items(
                    items = visibleNodes,
                    key = { "${it.isFolder}:${it.fullVirtualPath}" },
                    contentType = { if (it.isFolder) "dir" else "file" },
                ) { node ->
                    val entry = node.entry
                    val isSelected = if (node.isFolder) {
                        node.descendantIndices.isNotEmpty() &&
                            node.descendantIndices.all { viewer.selectedIndices.contains(it) }
                    } else {
                        entry != null && viewer.selectedIndices.contains(entry.index)
                    }

                    ArchiveEntryRow(
                        displayName = node.displayName,
                        isVirtualFolder = node.isFolder,
                        entry = entry,
                        selected = isSelected,
                        onClick = {
                            if (selectionMode) {
                                if (node.isFolder) {
                                    onToggleIndicesSelect(node.descendantIndices)
                                } else if (entry != null) {
                                    onToggleSelect(entry.index)
                                }
                            } else if (node.isFolder) {
                                onSetVirtualDir(node.fullVirtualPath)
                            } else {
                                sheetNode = node
                            }
                        },
                        onLongClick = {
                            if (node.isFolder) {
                                onToggleIndicesSelect(node.descendantIndices)
                            } else if (entry != null) {
                                onToggleSelect(entry.index)
                            }
                        },
                        onMoreClick = { sheetNode = node },
                    )
                }
            }
        }

        // Thumb-friendly Floating Dock when pasting regular files INTO an open .aura archive
        if (probe.isAura && clipboard is ClipboardState.FsItems) {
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
                    Icon(Icons.Rounded.AddToPhotos, null, tint = aura.accent, modifier = Modifier.size(19.dp))
                    Text(
                        text = s.addToAuraDock(clipboard.paths.size),
                        color = aura.text,
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.weight(1f),
                    )
                    IconButton(onClick = onClearClipboard, modifier = Modifier.size(34.dp)) {
                        Icon(Icons.Rounded.Close, s.cancel, tint = aura.muted, modifier = Modifier.size(18.dp))
                    }
                    Button(
                        onClick = onPasteFilesIntoAura,
                        shape = RoundedCornerShape(10.dp),
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp),
                    ) {
                        Text(s.paste, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                    }
                }
            }
        }
    }

    // Per-file / Per-folder Action Bottom Sheet
    sheetNode?.let { node ->
        val entry = node.entry
        val targetIndices = if (node.isFolder) node.descendantIndices else listOfNotNull(entry?.index)
        ModalBottomSheet(
            onDismissRequest = { sheetNode = null },
            containerColor = aura.panel,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 4.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(node.displayName, style = MaterialTheme.typography.titleMedium, color = aura.text)
                Text(
                    text = if (node.isFolder) {
                        s.folderInArchiveItems(targetIndices.size)
                    } else if (entry != null) {
                        "${AuraFormatters.formatBytes(entry.size)}  ·  ${entry.path}"
                    } else {
                        node.fullVirtualPath
                    },
                    fontSize = 12.sp,
                    color = aura.sub,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Spacer(Modifier.height(10.dp))

                if (node.isFolder) {
                    ArchiveSheetItem(Icons.Rounded.FolderOpen, s.openFolder) {
                        sheetNode = null
                        onSetVirtualDir(node.fullVirtualPath)
                    }
                } else if (entry != null) {
                    ArchiveSheetItem(Icons.AutoMirrored.Rounded.OpenInNew, s.open) {
                        sheetNode = null
                        onOpenSingleEntry(entry)
                    }
                }

                if (targetIndices.isNotEmpty()) {
                    ArchiveSheetItem(
                        icon = Icons.Rounded.ContentCopy,
                        label = if (node.isFolder) s.copyFolder else s.copyFile,
                        tint = aura.accent,
                    ) {
                        sheetNode = null
                        onCopyEntries(targetIndices, !node.isFolder)
                    }
                    ArchiveSheetItem(
                        icon = Icons.Rounded.Unarchive,
                        label = if (node.isFolder) s.extractFolderEllipsis else s.extractFileEllipsis,
                    ) {
                        sheetNode = null
                        pendingExtract = PendingExtract(
                            title = s.extractNamedTitle(node.displayName),
                            indices = targetIndices,
                            defaultDir = defaultSingleDestDir,
                            defaultFlat = !node.isFolder,
                        )
                    }
                    ArchiveSheetItem(Icons.Rounded.CheckCircleOutline, s.select) {
                        sheetNode = null
                        if (node.isFolder) {
                            onToggleIndicesSelect(targetIndices)
                        } else if (entry != null) {
                            onToggleSelect(entry.index)
                        }
                    }
                }

                if (probe.isAura && entry != null) {
                    HorizontalDivider(color = aura.line, thickness = 0.5.dp, modifier = Modifier.padding(vertical = 4.dp))
                    ArchiveSheetItem(Icons.Rounded.DriveFileRenameOutline, s.rename) {
                        sheetNode = null
                        renameTarget = entry
                    }
                    ArchiveSheetItem(Icons.Rounded.DeleteOutline, s.deleteFromAura, tint = aura.bad) {
                        sheetNode = null
                        onDeleteAuraEntries(listOf(entry.path))
                    }
                }

                Spacer(Modifier.height(22.dp))
            }
        }
    }

    pendingExtract?.let { req ->
        var destPath by remember(req) { mutableStateOf(req.defaultDir) }
        var flat by remember(req) { mutableStateOf(req.defaultFlat) }
        AlertDialog(
            onDismissRequest = { pendingExtract = null },
            title = { Text(req.title) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    OutlinedTextField(
                        value = destPath,
                        onValueChange = { destPath = it },
                        label = { Text(s.destinationFolderLabel) },
                        modifier = Modifier.fillMaxWidth(),
                    )
                    if (req.indices.isNotEmpty()) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(checked = flat, onCheckedChange = { flat = it })
                            Text(s.flatExtractCheckbox)
                        }
                    }
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        pendingExtract = null
                        onExtractEntries(destPath, req.indices, flat)
                    },
                    enabled = destPath.isNotBlank(),
                ) {
                    Text(s.extractBtn)
                }
            },
            dismissButton = {
                TextButton(onClick = { pendingExtract = null }) { Text(s.cancel) }
            },
        )
    }

    renameTarget?.let { entry ->
        TextInputDialog(
            title = s.renameEntryTitle,
            initialValue = entry.path,
            label = s.newArchivePathLabel,
            confirmText = s.apply,
            onDismiss = { renameTarget = null },
            onConfirm = { newPath ->
                renameTarget = null
                onRenameAuraEntry(entry.path, newPath)
            },
        )
    }
}

@Composable
private fun CompactActionChip(
    icon: ImageVector,
    label: String,
    primary: Boolean = false,
    onClick: () -> Unit,
) {
    val aura = LocalAuraColors.current
    Surface(
        onClick = onClick,
        shape = RoundedCornerShape(10.dp),
        color = if (primary) aura.accent else aura.raised,
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 11.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = if (primary) Color.White else aura.text,
                modifier = Modifier.size(15.dp),
            )
            Text(
                text = label,
                color = if (primary) Color.White else aura.text,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
            )
        }
    }
}

@Composable
private fun ArchiveSheetItem(
    icon: ImageVector,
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

private fun hasSubdirsInSelection(
    entries: List<ArchiveEntryItem>,
    selectedIndices: Set<Int>,
    currentVirtualDir: String,
): Boolean {
    val prefix = if (currentVirtualDir.isEmpty()) "" else "${currentVirtualDir.trimEnd('/')}/"
    return entries.any { e ->
        selectedIndices.contains(e.index) &&
            (e.isDir || e.path.trimStart('/').removePrefix(prefix).trimEnd('/').contains('/'))
    }
}

private fun buildVirtualNodes(
    entries: List<ArchiveEntryItem>,
    currentDir: String,
    searchQuery: String,
): List<VirtualNode> {
    if (searchQuery.isNotBlank()) {
        val q = searchQuery.trim().lowercase()
        return entries
            .filter { it.path.lowercase().contains(q) || it.name.lowercase().contains(q) }
            .map { e ->
                val kids = if (e.isDir) {
                    val dirPref = "${e.path.trimStart('/').trimEnd('/')}/"
                    entries.filter { it.path.trimStart('/').startsWith(dirPref) || it.index == e.index }
                        .map { it.index }
                } else {
                    listOf(e.index)
                }
                VirtualNode(e.path, e.path, e.isDir, e, kids)
            }
    }

    val prefix = if (currentDir.isEmpty()) "" else "${currentDir.trimEnd('/')}/"
    val folderDescendants = linkedMapOf<String, MutableList<Int>>()
    val folderFullPaths = linkedMapOf<String, String>()
    val folderEntries = linkedMapOf<String, ArchiveEntryItem>()
    val files = mutableListOf<VirtualNode>()

    for (entry in entries) {
        val clean = entry.path.trimStart('/')
        if (prefix.isNotEmpty() && !clean.startsWith(prefix)) continue
        val rest = clean.removePrefix(prefix).trimEnd('/')
        if (rest.isEmpty()) continue
        val slash = rest.indexOf('/')
        if (slash >= 0) {
            val childDirName = rest.substring(0, slash)
            val fullDir = if (prefix.isEmpty()) childDirName else "$prefix$childDirName"
            folderFullPaths.putIfAbsent(childDirName, fullDir)
            folderDescendants.getOrPut(childDirName) { mutableListOf() }.add(entry.index)
        } else if (entry.isDir) {
            val fullDir = if (prefix.isEmpty()) rest else "$prefix$rest"
            folderFullPaths[rest] = fullDir
            folderEntries[rest] = entry
            folderDescendants.getOrPut(rest) { mutableListOf() }.add(entry.index)
        } else {
            files.add(VirtualNode(rest, clean, isFolder = false, entry = entry, descendantIndices = listOf(entry.index)))
        }
    }

    val folders = folderFullPaths.map { (name, fullPath) ->
        VirtualNode(
            displayName = name,
            fullVirtualPath = fullPath,
            isFolder = true,
            entry = folderEntries[name],
            descendantIndices = folderDescendants[name]?.distinct().orEmpty(),
        )
    }

    return folders.sortedBy { it.displayName.lowercase() } +
        files.sortedBy { it.displayName.lowercase() }
}
