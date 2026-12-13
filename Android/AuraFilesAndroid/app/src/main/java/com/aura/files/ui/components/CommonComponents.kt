package com.aura.files.ui.components

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.InsertDriveFile
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.nativecore.ArchiveEntryItem
import com.aura.files.nativecore.FsEntry
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors

/**
 * Clean borderless tonal container (no heavy wireframe borders).
 */
@Composable
fun AuraSurfaceCard(
    modifier: Modifier = Modifier,
    containerColor: Color = LocalAuraColors.current.panel,
    onClick: (() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val shape = RoundedCornerShape(18.dp)
    if (onClick != null) {
        Surface(
            onClick = onClick,
            modifier = modifier,
            shape = shape,
            color = containerColor,
        ) {
            Column(content = content)
        }
    } else {
        Surface(
            modifier = modifier,
            shape = shape,
            color = containerColor,
        ) {
            Column(content = content)
        }
    }
}

/**
 * Subtle, restrained inline pill tag (no harsh neon borders).
 */
@Composable
fun AuraPillBadge(
    text: String,
    tint: Color,
    icon: ImageVector? = null,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier = modifier
            .clip(RoundedCornerShape(6.dp))
            .background(tint.copy(alpha = 0.13f))
            .padding(horizontal = 7.dp, vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (icon != null) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = tint,
                modifier = Modifier.size(12.dp),
            )
        }
        Text(
            text = text,
            color = tint,
            fontSize = 11.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}

/**
 * Clean text-only breadcrumb path strip (like Solid Explorer / Material Files).
 */
@Composable
fun BreadcrumbBar(
    rootLabel: String,
    segments: List<Pair<String, String>>,
    onSelect: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val aura = LocalAuraColors.current
    Row(
        modifier = modifier
            .horizontalScroll(rememberScrollState()),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        segments.forEachIndexed { idx, (label, target) ->
            val isLast = idx == segments.lastIndex
            Text(
                text = if (idx == 0) rootLabel else label,
                color = if (isLast) aura.text else aura.sub,
                fontSize = 13.sp,
                fontWeight = if (isLast) FontWeight.SemiBold else FontWeight.Normal,
                maxLines = 1,
                modifier = Modifier
                    .clip(RoundedCornerShape(6.dp))
                    .clickable { onSelect(target) }
                    .padding(horizontal = 6.dp, vertical = 4.dp),
            )
            if (!isLast) {
                Icon(
                    imageVector = Icons.Rounded.ChevronRight,
                    contentDescription = null,
                    tint = aura.muted,
                    modifier = Modifier.size(15.dp),
                )
            }
        }
    }
}

fun iconForCategory(entry: FsEntry, folderTint: Color = Color(0xFFE5A93C)): Pair<ImageVector, Color> {
    return when {
        entry.isDir -> Icons.Rounded.Folder to folderTint
        entry.isAura -> Icons.Rounded.Inventory2 to Color(0xFF4C8DFF)
        entry.isArchive -> Icons.Rounded.FolderZip to Color(0xFFE5A93C)
        entry.category == "images" -> Icons.Rounded.Image to Color(0xFF34C785)
        entry.category == "video" -> Icons.Rounded.PlayCircleFilled to Color(0xFFF0646F)
        entry.category == "audio" -> Icons.Rounded.MusicNote to Color(0xFF9B7BFF)
        entry.category == "documents" -> Icons.Rounded.Description to Color(0xFF4C8DFF)
        entry.category == "apk" -> Icons.Rounded.Android to Color(0xFF34C785)
        entry.category == "code" -> Icons.Rounded.Code to Color(0xFFF0A742)
        else -> Icons.AutoMirrored.Rounded.InsertDriveFile to Color(0xFF8C95A6)
    }
}

/**
 * Clean, high-density edge-to-edge file row (Solid Explorer / Material Files aesthetic).
 * Zero heavy card borders around every item.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun FileListRow(
    entry: FsEntry,
    selected: Boolean,
    selectionMode: Boolean,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
    onMoreClick: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val (icon, tint) = remember(entry.isDir, entry.isAura, entry.isArchive, entry.category, aura.folderTint) {
        iconForCategory(entry, aura.folderTint)
    }
    val metaLine = remember(entry.isDir, entry.childrenCount, entry.size, entry.mtimeUnix, s) {
        val left = if (entry.isDir) {
            entry.childrenCount?.let { s.itemsShort(it) } ?: s.folder
        } else {
            AuraFormatters.formatBytes(entry.size)
        }
        "$left  ·  ${AuraFormatters.formatDate(entry.mtimeUnix)}"
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(if (selected) aura.accentWash.copy(alpha = 0.7f) else Color.Transparent)
            .combinedClickable(onClick = onClick, onLongClick = onLongClick),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 16.dp, end = 6.dp, top = 9.dp, bottom = 9.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            // Crisp clean icon avatar
            Box(
                modifier = Modifier
                    .size(40.dp)
                    .clip(CircleShape)
                    .background(
                        if (selected) aura.accent else tint.copy(alpha = if (aura.isDark) 0.14f else 0.12f)
                    ),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = if (selected) Icons.Rounded.Check else icon,
                    contentDescription = null,
                    tint = if (selected) Color.White else tint,
                    modifier = Modifier.size(21.dp),
                )
            }

            Spacer(Modifier.width(14.dp))

            Column(modifier = Modifier.weight(1f)) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Text(
                        text = entry.name,
                        color = aura.text,
                        style = MaterialTheme.typography.titleMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (entry.auraIsKem) {
                        Icon(
                            imageVector = Icons.Rounded.Shield,
                            contentDescription = "ML-KEM-768",
                            tint = aura.good,
                            modifier = Modifier.size(14.dp),
                        )
                    } else if (entry.auraEncrypted) {
                        Icon(
                            imageVector = Icons.Rounded.Lock,
                            contentDescription = s.encryptedDesc,
                            tint = aura.warn,
                            modifier = Modifier.size(14.dp),
                        )
                    }
                    if (entry.isAura) {
                        Text(
                            text = "AURA",
                            color = aura.accent,
                            fontSize = 10.sp,
                            fontWeight = FontWeight.Bold,
                            modifier = Modifier
                                .clip(RoundedCornerShape(4.dp))
                                .background(aura.accent.copy(alpha = 0.14f))
                                .padding(horizontal = 4.dp, vertical = 1.dp),
                        )
                    }
                }
                Spacer(Modifier.height(2.dp))
                Text(
                    text = metaLine,
                    color = aura.sub,
                    style = MaterialTheme.typography.bodyMedium,
                    fontSize = 12.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            if (selectionMode) {
                Checkbox(
                    checked = selected,
                    onCheckedChange = { onClick() },
                )
            } else {
                IconButton(
                    onClick = onMoreClick,
                    modifier = Modifier.size(38.dp),
                ) {
                    Icon(
                        imageVector = Icons.Rounded.MoreVert,
                        contentDescription = s.actionsDesc,
                        tint = aura.muted,
                        modifier = Modifier.size(19.dp),
                    )
                }
            }
        }
        HorizontalDivider(
            modifier = Modifier.padding(start = 70.dp),
            thickness = 0.5.dp,
            color = aura.line.copy(alpha = 0.7f),
        )
    }
}

/**
 * Clean 3-column grid tile for optional Grid View mode.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun FileGridTile(
    entry: FsEntry,
    selected: Boolean,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val (icon, tint) = remember(entry.isDir, entry.isAura, entry.isArchive, entry.category, aura.folderTint) {
        iconForCategory(entry, aura.folderTint)
    }
    val sizeText = remember(entry.isDir, entry.size, s) {
        if (entry.isDir) s.folder else AuraFormatters.formatBytes(entry.size)
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(if (selected) aura.accentWash else aura.panel.copy(alpha = 0.65f))
            .combinedClickable(onClick = onClick, onLongClick = onLongClick)
            .padding(horizontal = 8.dp, vertical = 12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Box(contentAlignment = Alignment.TopEnd) {
            Box(
                modifier = Modifier
                    .size(46.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(if (selected) aura.accent else tint.copy(alpha = 0.14f)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = if (selected) Icons.Rounded.Check else icon,
                    contentDescription = null,
                    tint = if (selected) Color.White else tint,
                    modifier = Modifier.size(25.dp),
                )
            }
            if (entry.auraIsKem || entry.auraEncrypted) {
                Icon(
                    imageVector = if (entry.auraIsKem) Icons.Rounded.Shield else Icons.Rounded.Lock,
                    contentDescription = null,
                    tint = if (entry.auraIsKem) aura.good else aura.warn,
                    modifier = Modifier
                        .offset(x = 3.dp, y = (-3).dp)
                        .size(14.dp),
                )
            }
        }
        Text(
            text = entry.name,
            color = aura.text,
            fontSize = 12.5.sp,
            fontWeight = FontWeight.Medium,
            textAlign = TextAlign.Center,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            lineHeight = 16.sp,
        )
        Text(
            text = sizeText,
            color = aura.sub,
            fontSize = 11.sp,
            maxLines = 1,
        )
    }
}

/**
 * Clean edge-to-edge archive entry row matching the file browser aesthetic.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun ArchiveEntryRow(
    displayName: String,
    isVirtualFolder: Boolean,
    entry: ArchiveEntryItem?,
    selected: Boolean,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
    onMoreClick: (() -> Unit)? = null,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val tint = if (isVirtualFolder) aura.folderTint else aura.accent
    val subLine = remember(isVirtualFolder, entry?.size, entry?.packed, entry?.ratioPercent, s) {
        if (isVirtualFolder || entry == null) {
            s.folderInArchive
        } else {
            val orig = AuraFormatters.formatBytes(entry.size)
            if (entry.packed > 0) "$orig  →  ${AuraFormatters.formatBytes(entry.packed)} (${entry.ratioPercent}%)" else orig
        }
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(if (selected) aura.accentWash.copy(alpha = 0.7f) else Color.Transparent)
            .combinedClickable(onClick = onClick, onLongClick = onLongClick),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 16.dp, end = 6.dp, top = 9.dp, bottom = 9.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                modifier = Modifier
                    .size(38.dp)
                    .clip(CircleShape)
                    .background(if (selected) aura.accent else tint.copy(alpha = 0.14f)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = when {
                        selected -> Icons.Rounded.Check
                        isVirtualFolder -> Icons.Rounded.Folder
                        else -> Icons.AutoMirrored.Rounded.InsertDriveFile
                    },
                    contentDescription = null,
                    tint = if (selected) Color.White else tint,
                    modifier = Modifier.size(19.dp),
                )
            }
            Spacer(Modifier.width(14.dp))
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = displayName,
                    color = aura.text,
                    style = MaterialTheme.typography.titleMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Spacer(Modifier.height(2.dp))
                Text(
                    text = subLine,
                    color = aura.sub,
                    style = MaterialTheme.typography.bodyMedium,
                    fontSize = 12.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (onMoreClick != null) {
                IconButton(
                    onClick = onMoreClick,
                    modifier = Modifier.size(38.dp),
                ) {
                    Icon(
                        imageVector = Icons.Rounded.MoreVert,
                        contentDescription = s.actionsDesc,
                        tint = aura.muted,
                        modifier = Modifier.size(19.dp),
                    )
                }
            }
        }
        HorizontalDivider(
            modifier = Modifier.padding(start = 68.dp),
            thickness = 0.5.dp,
            color = aura.line.copy(alpha = 0.7f),
        )
    }
}

@Composable
fun EmptyStateView(
    icon: ImageVector,
    title: String,
    subtitle: String,
    actionLabel: String? = null,
    onAction: (() -> Unit)? = null,
) {
    val aura = LocalAuraColors.current
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 32.dp, vertical = 48.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(
            modifier = Modifier
                .size(64.dp)
                .clip(CircleShape)
                .background(aura.panel),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = aura.muted,
                modifier = Modifier.size(28.dp),
            )
        }
        Text(text = title, style = MaterialTheme.typography.titleLarge, color = aura.text)
        Text(
            text = subtitle,
            style = MaterialTheme.typography.bodyMedium,
            color = aura.sub,
            textAlign = TextAlign.Center,
        )
        if (actionLabel != null && onAction != null) {
            Spacer(Modifier.height(4.dp))
            FilledTonalButton(onClick = onAction) {
                Text(actionLabel)
            }
        }
    }
}
