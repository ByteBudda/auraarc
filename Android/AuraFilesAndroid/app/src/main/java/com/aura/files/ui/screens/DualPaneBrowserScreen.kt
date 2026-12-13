package com.aura.files.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Folder
import androidx.compose.material.icons.rounded.FolderZip
import androidx.compose.material.icons.rounded.Inventory2
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.nativecore.FsEntry
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.state.AuraUiState
import com.aura.files.ui.state.AuraViewModel
import com.aura.files.ui.state.ClipboardMode
import com.aura.files.ui.theme.LocalAuraColors
import kotlinx.coroutines.launch
import java.io.File

/**
 * Solid Explorer–style dual-pane file & archive browser.
 * Slim segmented pane switcher + fluid HorizontalPager swipe between 2 panels.
 */
@Composable
fun DualPaneBrowserScreen(
    state: AuraUiState,
    viewModel: AuraViewModel,
    onOpenExternalFile: (FsEntry) -> Unit,
    onShareFile: (FsEntry) -> Unit,
    onPickFilesToAppend: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val scope = rememberCoroutineScope()
    val pagerState = rememberPagerState(
        initialPage = state.activePaneIndex.coerceIn(0, 1),
        pageCount = { 2 },
    )

    LaunchedEffect(state.activePaneIndex) {
        val target = state.activePaneIndex.coerceIn(0, 1)
        if (pagerState.currentPage != target) {
            pagerState.animateScrollToPage(target)
        }
    }

    LaunchedEffect(pagerState.currentPage) {
        if (state.activePaneIndex != pagerState.currentPage) {
            viewModel.setActivePane(pagerState.currentPage)
        }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(aura.bg)
            .statusBarsPadding(),
    ) {
        // Slim segmented dual-pane switcher (clean tonal pill, zero heavy wireframes)
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .background(aura.bg)
                .padding(horizontal = 14.dp, vertical = 6.dp),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(aura.panel)
                    .padding(3.dp),
                horizontalArrangement = Arrangement.spacedBy(3.dp),
            ) {
                for (idx in 0..1) {
                    val pane = state.panes[idx]
                    val isActive = pagerState.currentPage == idx
                    val isArchiveOpen = pane.archiveViewer != null
                    val isAuraOpen = pane.archiveViewer?.listing?.probe?.isAura == true
                    Row(
                        modifier = Modifier
                            .weight(1f)
                            .clip(RoundedCornerShape(9.dp))
                            .background(if (isActive) aura.raised else aura.panel)
                            .clickable {
                                scope.launch { pagerState.animateScrollToPage(idx) }
                            }
                            .padding(horizontal = 10.dp, vertical = 7.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.Center,
                    ) {
                        Icon(
                            imageVector = when {
                                isAuraOpen -> Icons.Rounded.Inventory2
                                isArchiveOpen -> Icons.Rounded.FolderZip
                                else -> Icons.Rounded.Folder
                            },
                            contentDescription = null,
                            tint = when {
                                isActive && isAuraOpen -> aura.accent
                                isActive -> aura.folderTint
                                else -> aura.muted
                            },
                            modifier = Modifier.size(15.dp),
                        )
                        Spacer(Modifier.width(6.dp))
                        Text(
                            text = pane.tabTitle(s.storage),
                            color = if (isActive) aura.text else aura.sub,
                            fontSize = 12.5.sp,
                            fontWeight = if (isActive) FontWeight.SemiBold else FontWeight.Normal,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }

        // Swipeable 2-pane content
        HorizontalPager(
            state = pagerState,
            beyondViewportPageCount = 1,
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
        ) { pageIdx ->
            val pane = state.panes[pageIdx]
            val otherPane = state.otherPane(pageIdx)
            val otherPaneFsDir = if (otherPane.archiveViewer == null) otherPane.currentPath else null
            val viewer = pane.archiveViewer

            if (viewer != null) {
                ArchiveViewerScreen(
                    viewer = viewer,
                    defaultExtractRoot = pane.currentPath,
                    otherPaneDir = otherPaneFsDir,
                    clipboard = state.clipboard,
                    onClose = { viewModel.closeArchiveViewer(pageIdx) },
                    onSetVirtualDir = { viewModel.setArchiveVirtualDir(it, pageIdx) },
                    onSetSearch = { viewModel.setArchiveSearch(it, pageIdx) },
                    onToggleSelect = { viewModel.toggleArchiveEntrySelection(it, pageIdx) },
                    onToggleIndicesSelect = { viewModel.toggleArchiveIndicesSelection(it, pageIdx) },
                    onSelectAll = { viewModel.selectAllArchiveEntries(it, pageIdx) },
                    onClearSelection = { viewModel.clearArchiveSelection(pageIdx) },
                    onCopyEntries = { indices, flat ->
                        viewModel.copyArchiveEntriesToClipboard(indices, flat, pageIdx)
                    },
                    onExtractEntries = { dest, indices, flat ->
                        viewModel.extractArchiveEntries(dest, indices, flat, paneIndex = pageIdx)
                    },
                    onOpenSingleEntry = { entry ->
                        viewModel.extractAndOpenSingleEntry(entry, pageIdx)
                    },
                    onPasteFilesIntoAura = { viewModel.pasteClipboardHere(pageIdx) },
                    onClearClipboard = viewModel::clearClipboard,
                    onVerify = { viewModel.verifyCurrentArchive(pageIdx) },
                    onPickFilesToAppend = {
                        viewModel.setActivePane(pageIdx)
                        onPickFilesToAppend()
                    },
                    onDeleteAuraEntries = { viewModel.deleteEntriesFromAura(it, pageIdx) },
                    onRenameAuraEntry = { oldName, newName ->
                        viewModel.renameAuraEntry(oldName, newName, pageIdx)
                    },
                    onGcAura = { viewModel.gcCurrentAura(pageIdx) },
                    onJoinVolumes = { viewModel.joinCurrentAuraVolumes(pageIdx) },
                )
            } else {
                FileBrowserScreen(
                    pane = pane,
                    rootStoragePath = state.rootStoragePath,
                    clipboard = state.clipboard,
                    onOpenDir = { viewModel.loadDirectory(it, pageIdx) },
                    onNavigateUp = { viewModel.navigateUp(pageIdx) },
                    onOpenArchive = { viewModel.openArchive(it, paneIndex = pageIdx) },
                    onQuickExtractArchive = { viewModel.quickExtractArchive(it, pageIdx) },
                    onImportKeyFile = { path ->
                        val label = File(path).nameWithoutExtension.ifBlank { s.keyDefaultLabel }
                        viewModel.importKeyFile(path, label, setDefault = false)
                    },
                    onOpenExternalFile = onOpenExternalFile,
                    onOpenFileSmart = { entry ->
                        if (!viewModel.openFileSmart(entry, pageIdx)) {
                            onOpenExternalFile(entry)
                        }
                    },
                    onOpenAsText = { viewModel.openAsText(it, readOnly = false) },
                    onShareFile = onShareFile,
                    onSearch = { viewModel.searchInCurrentDir(it, pageIdx) },
                    onSortChange = { sort, desc -> viewModel.updateSort(sort, desc, pageIdx) },
                    onToggleHidden = { viewModel.toggleShowHidden(pageIdx) },
                    onToggleGridMode = { viewModel.toggleGridMode(pageIdx) },
                    onToggleSelect = { viewModel.toggleSelectPath(it, pageIdx) },
                    onSelectAll = { viewModel.selectAllVisible(pageIdx) },
                    onClearSelection = { viewModel.clearSelection(pageIdx) },
                    onCopyPaths = { viewModel.setFsClipboard(ClipboardMode.Copy, it, pageIdx) },
                    onMovePaths = { viewModel.setFsClipboard(ClipboardMode.Move, it, pageIdx) },
                    onPasteClipboard = { viewModel.pasteClipboardHere(pageIdx) },
                    onClearClipboard = viewModel::clearClipboard,
                    onCreateFolder = { viewModel.createFolder(it, pageIdx) },
                    onCreateTextFile = { viewModel.createTextFile(it, pageIdx) },
                    onRenameEntry = { entry, newName -> viewModel.renameFile(entry, newName, pageIdx) },
                    onDeletePaths = { viewModel.deleteFiles(it, pageIdx) },
                    onCompressPaths = { viewModel.startCompressDraft(it, pageIdx) },
                    onInspectDetails = viewModel::inspectFileDetails,
                    onProbeHybr = { viewModel.probeFileInCodecLab(it) },
                )
            }
        }
    }
}
