package com.aura.files.ui.screens

import android.os.Environment
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.InsertDriveFile
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.nativecore.FsEntry
import com.aura.files.ui.components.AuraSurfaceCard
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.state.AuraUiState
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors
import java.io.File

@Composable
fun HomeDashboardScreen(
    state: AuraUiState,
    onRefresh: () -> Unit,
    onToggleTheme: (Boolean) -> Unit,
    onOpenPath: (String) -> Unit,
    onOpenCategory: (String) -> Unit,
    onOpenArchive: (String) -> Unit,
    onOpenVault: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .background(aura.bg)
            .statusBarsPadding(),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        // Minimal clean header
        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "AuraFiles",
                    style = MaterialTheme.typography.headlineSmall,
                    color = aura.text,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    IconButton(onClick = { onToggleTheme(!state.darkTheme) }) {
                        Icon(
                            imageVector = if (state.darkTheme) Icons.Rounded.LightMode else Icons.Rounded.DarkMode,
                            contentDescription = s.toggleThemeDesc,
                            tint = aura.sub,
                            modifier = Modifier.size(21.dp),
                        )
                    }
                    IconButton(onClick = onRefresh) {
                        Icon(
                            imageVector = Icons.Rounded.Refresh,
                            contentDescription = s.refresh,
                            tint = aura.sub,
                            modifier = Modifier.size(21.dp),
                        )
                    }
                }
            }
        }

        // Minimalist Storage Hero Card
        item {
            val info = state.storageInfo
            val total = info?.totalBytes ?: 1L
            val used = info?.usedBytes ?: 0L
            val free = info?.freeBytes ?: 0L
            val fraction = if (total > 0L) (used.toFloat() / total.toFloat()).coerceIn(0f, 1f) else 0f

            AuraSurfaceCard(onClick = { onOpenPath(state.rootStoragePath) }) {
                Column(
                    modifier = Modifier.padding(18.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.Top,
                    ) {
                        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Text(
                                text = s.internalStorage,
                                style = MaterialTheme.typography.titleMedium,
                                color = aura.text,
                            )
                            Text(
                                text = s.freeOfTotal(AuraFormatters.formatBytes(free), AuraFormatters.formatBytes(total)),
                                style = MaterialTheme.typography.bodyMedium,
                                color = aura.sub,
                            )
                        }
                        Text(
                            text = "${(fraction * 100).toInt()}%",
                            fontSize = 20.sp,
                            fontWeight = FontWeight.Bold,
                            color = aura.text,
                        )
                    }

                    LinearProgressIndicator(
                        progress = { fraction },
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(7.dp)
                            .clip(RoundedCornerShape(4.dp)),
                        color = aura.accent,
                        trackColor = aura.raised,
                    )
                }
            }
        }

        // Quick-access places strip (airy, touch-friendly)
        item {
            val shortcuts = listOf(
                Triple(s.shortcutDownloads, Environment.DIRECTORY_DOWNLOADS, Icons.Rounded.Download),
                Triple(s.shortcutDocuments, Environment.DIRECTORY_DOCUMENTS, Icons.Rounded.Description),
                Triple(s.shortcutCamera, Environment.DIRECTORY_DCIM, Icons.Rounded.PhotoCamera),
                Triple(s.shortcutPhotos, Environment.DIRECTORY_PICTURES, Icons.Rounded.Image),
                Triple(s.shortcutMusic, Environment.DIRECTORY_MUSIC, Icons.Rounded.MusicNote),
            )
            LazyRow(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                items(shortcuts) { (label, dirType, icon) ->
                    val dir = Environment.getExternalStoragePublicDirectory(dirType)
                    Surface(
                        onClick = { onOpenPath(dir.absolutePath) },
                        shape = RoundedCornerShape(14.dp),
                        color = aura.panel,
                    ) {
                        Row(
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 11.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Icon(icon, null, tint = aura.accent, modifier = Modifier.size(18.dp))
                            Text(
                                text = label,
                                color = aura.text,
                                fontSize = 13.5.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                    }
                }
            }
        }

        // Unified Categories Container (clean 2-column grid inside ONE calm surface)
        item {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    text = s.categoriesHeader,
                    style = MaterialTheme.typography.titleMedium,
                    color = aura.sub,
                    modifier = Modifier.padding(start = 4.dp),
                )
                val stats = state.categoryScan?.categories.orEmpty()
                AuraSurfaceCard {
                    Column(modifier = Modifier.padding(6.dp)) {
                        stats.chunked(2).forEachIndexed { rowIdx, pair ->
                            if (rowIdx > 0) {
                                HorizontalDivider(
                                    modifier = Modifier.padding(horizontal = 12.dp),
                                    thickness = 0.5.dp,
                                    color = aura.line.copy(alpha = 0.7f),
                                )
                            }
                            Row(modifier = Modifier.fillMaxWidth()) {
                                pair.forEach { cat ->
                                    val (icon, tint) = categoryVisual(cat.category)
                                    Row(
                                        modifier = Modifier
                                            .weight(1f)
                                            .clip(RoundedCornerShape(12.dp))
                                            .clickable { onOpenCategory(cat.category) }
                                            .padding(horizontal = 12.dp, vertical = 12.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                                    ) {
                                        Box(
                                            modifier = Modifier
                                                .size(36.dp)
                                                .clip(CircleShape)
                                                .background(tint.copy(alpha = 0.14f)),
                                            contentAlignment = Alignment.Center,
                                        ) {
                                            Icon(icon, null, tint = tint, modifier = Modifier.size(18.dp))
                                        }
                                        Column(modifier = Modifier.weight(1f)) {
                                            Text(
                                                text = AuraFormatters.formatCategoryName(cat.category, s),
                                                color = aura.text,
                                                fontSize = 14.sp,
                                                fontWeight = FontWeight.Medium,
                                                maxLines = 1,
                                            )
                                            Text(
                                                text = "${cat.count} · ${AuraFormatters.formatBytes(cat.totalBytes)}",
                                                color = aura.sub,
                                                fontSize = 11.5.sp,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                    }
                                }
                                if (pair.size == 1) Spacer(Modifier.weight(1f))
                            }
                        }
                    }
                }
            }
        }

        // Compact Vault Status Row
        item {
            val vs = state.vaultStatus
            val unlocked = vs?.unlocked == true
            AuraSurfaceCard(onClick = onOpenVault) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(40.dp)
                            .clip(CircleShape)
                            .background((if (unlocked) aura.good else aura.accent).copy(alpha = 0.14f)),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            imageVector = if (unlocked) Icons.Rounded.VerifiedUser else Icons.Rounded.Key,
                            contentDescription = null,
                            tint = if (unlocked) aura.good else aura.accent,
                            modifier = Modifier.size(20.dp),
                        )
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = s.keyVaultTitle,
                            style = MaterialTheme.typography.titleMedium,
                            color = aura.text,
                        )
                        Text(
                            text = when {
                                unlocked -> s.vaultUnlockedSummary(vs?.keyCount ?: 0, vs?.bindingCount ?: 0)
                                vs?.exists == true -> s.vaultLockedHint
                                else -> s.vaultSetupHint
                            },
                            style = MaterialTheme.typography.bodyMedium,
                            color = aura.sub,
                        )
                    }
                    Icon(Icons.Rounded.ChevronRight, null, tint = aura.muted)
                }
            }
        }

        // Recent Archives (single clean grouped list!)
        val archives = state.categoryScan?.recentArchives.orEmpty()
        if (archives.isNotEmpty()) {
            item {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(
                        text = s.recentArchivesHeader,
                        style = MaterialTheme.typography.titleMedium,
                        color = aura.sub,
                        modifier = Modifier.padding(start = 4.dp),
                    )
                    AuraSurfaceCard {
                        Column {
                            archives.forEachIndexed { idx, arc: FsEntry ->
                                if (idx > 0) {
                                    HorizontalDivider(
                                        modifier = Modifier.padding(start = 66.dp),
                                        thickness = 0.5.dp,
                                        color = aura.line.copy(alpha = 0.7f),
                                    )
                                }
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clickable { onOpenArchive(arc.path) }
                                        .padding(horizontal = 16.dp, vertical = 12.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                                ) {
                                    val tint = if (arc.isAura) aura.accent else aura.folderTint
                                    Box(
                                        modifier = Modifier
                                            .size(38.dp)
                                            .clip(CircleShape)
                                            .background(tint.copy(alpha = 0.14f)),
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        Icon(
                                            imageVector = if (arc.isAura) Icons.Rounded.Inventory2 else Icons.Rounded.FolderZip,
                                            contentDescription = null,
                                            tint = tint,
                                            modifier = Modifier.size(19.dp),
                                        )
                                    }
                                    Column(modifier = Modifier.weight(1f)) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                                        ) {
                                            Text(
                                                text = arc.name,
                                                color = aura.text,
                                                style = MaterialTheme.typography.titleMedium,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                                modifier = Modifier.weight(1f, fill = false),
                                            )
                                            if (arc.auraIsKem) {
                                                Icon(Icons.Rounded.Shield, null, tint = aura.good, modifier = Modifier.size(14.dp))
                                            } else if (arc.auraEncrypted) {
                                                Icon(Icons.Rounded.Lock, null, tint = aura.warn, modifier = Modifier.size(14.dp))
                                            }
                                        }
                                        Text(
                                            text = "${AuraFormatters.formatBytes(arc.size)}  ·  ${File(arc.path).parentFile?.name ?: ""}",
                                            color = aura.sub,
                                            fontSize = 12.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    Icon(Icons.Rounded.ChevronRight, null, tint = aura.muted, modifier = Modifier.size(18.dp))
                                }
                            }
                        }
                    }
                }
            }
        }

        item { Spacer(Modifier.height(12.dp)) }
    }
}

private fun categoryVisual(category: String): Pair<ImageVector, Color> = when (category) {
    "archives" -> Icons.Rounded.Inventory2 to Color(0xFF4C8DFF)
    "documents" -> Icons.Rounded.Description to Color(0xFF4C8DFF)
    "images" -> Icons.Rounded.Image to Color(0xFF34C785)
    "video" -> Icons.Rounded.PlayCircleFilled to Color(0xFFF0646F)
    "audio" -> Icons.Rounded.MusicNote to Color(0xFF9B7BFF)
    "apk" -> Icons.Rounded.Android to Color(0xFF34C785)
    "code" -> Icons.Rounded.Code to Color(0xFFF0A742)
    else -> Icons.AutoMirrored.Rounded.InsertDriveFile to Color(0xFF8C95A6)
}
