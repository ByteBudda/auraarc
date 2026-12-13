package com.aura.files.ui.screens

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.InsertDriveFile
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.nativecore.KeyCard
import com.aura.files.ui.components.AuraPillBadge
import com.aura.files.ui.components.AuraSurfaceCard
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.state.CompressDraft
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors
import java.io.File
import kotlin.math.roundToInt

private val FORMATS = listOf("aura", "7z", "zip", "tar.zst", "tar.gz", "tar.xz", "tar.bz2", "tar")
private val VOLUME_PRESETS_MB = listOf<Long?>(null, 10L, 50L, 100L, 500L, 1024L)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CompressScreen(
    draft: CompressDraft,
    vaultUnlocked: Boolean,
    vaultKeys: List<KeyCard>,
    onUpdateDraft: ((CompressDraft) -> CompressDraft) -> Unit,
    onPickMoreSources: () -> Unit,
    onOpenVaultTab: () -> Unit,
    onCancel: () -> Unit,
    onStartCompress: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val isAura = draft.format == "aura"
    val maxLevel = if (isAura) 22 else 9

    val auraMethods = listOf(
        "hybr" to s.methodHybr,
        "auto" to s.methodAuto,
        "zstd" to s.methodZstd,
        "lzma2" to s.methodLzma2,
    )

    Scaffold(
        containerColor = aura.bg,
        topBar = {
            TopAppBar(
                colors = TopAppBarDefaults.topAppBarColors(containerColor = aura.bg),
                navigationIcon = {
                    IconButton(onClick = onCancel) {
                        Icon(Icons.Rounded.Close, s.close, tint = aura.text)
                    }
                },
                title = {
                    Column {
                        Text(s.createArchiveTitle, color = aura.text, style = MaterialTheme.typography.titleLarge)
                        Text(
                            s.sourcesSubtitle(draft.sources.size, draft.format),
                            color = aura.accent,
                            fontSize = 12.sp,
                        )
                    }
                },
            )
        },
        bottomBar = {
            Surface(color = aura.side) {
                Column {
                    HorizontalDivider(thickness = 0.5.dp, color = aura.line)
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .navigationBarsPadding()
                            .padding(horizontal = 16.dp, vertical = 12.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        OutlinedButton(onClick = onCancel, modifier = Modifier.weight(1f)) {
                            Text(s.cancel)
                        }
                        Button(
                            onClick = onStartCompress,
                            modifier = Modifier.weight(2f),
                            enabled = draft.sources.isNotEmpty() && draft.outputName.isNotBlank(),
                        ) {
                            Icon(Icons.Rounded.Inventory2, null, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(8.dp))
                            Text(s.compressIntoBtn(draft.format))
                        }
                    }
                }
            }
        },
    ) { padding ->
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding),
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            item {
                AuraSurfaceCard {
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Text(s.nameAndLocation, style = MaterialTheme.typography.titleMedium, color = aura.text)
                        OutlinedTextField(
                            value = draft.outputName,
                            onValueChange = { v -> onUpdateDraft { it.copy(outputName = v) } },
                            label = { Text(s.archiveNameLabel) },
                            suffix = { Text(".${draft.format}") },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        OutlinedTextField(
                            value = draft.outputDir,
                            onValueChange = { v -> onUpdateDraft { it.copy(outputDir = v) } },
                            label = { Text(s.saveDirLabel) },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                }
            }

            item {
                AuraSurfaceCard {
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(s.sourcesHeader(draft.sources.size), style = MaterialTheme.typography.titleMedium, color = aura.text)
                            TextButton(onClick = onPickMoreSources) {
                                Icon(Icons.Rounded.Add, null, modifier = Modifier.size(16.dp))
                                Spacer(Modifier.width(4.dp))
                                Text(s.addMoreBtn)
                            }
                        }
                        draft.sources.forEach { src ->
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Icon(
                                    if (File(src).isDirectory) Icons.Rounded.Folder else Icons.AutoMirrored.Rounded.InsertDriveFile,
                                    null,
                                    tint = if (File(src).isDirectory) aura.folderTint else aura.accent,
                                    modifier = Modifier.size(18.dp),
                                )
                                Spacer(Modifier.width(8.dp))
                                Text(
                                    text = File(src).name,
                                    color = aura.text,
                                    fontSize = 13.5.sp,
                                    modifier = Modifier.weight(1f),
                                )
                                if (draft.sources.size > 1) {
                                    IconButton(
                                        onClick = {
                                            onUpdateDraft { d -> d.copy(sources = d.sources.filterNot { it == src }) }
                                        }
                                    ) {
                                        Icon(Icons.Rounded.Close, null, tint = aura.muted, modifier = Modifier.size(16.dp))
                                    }
                                }
                            }
                        }
                    }
                }
            }

            item {
                AuraSurfaceCard {
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Text(s.archiveFormatHeader, style = MaterialTheme.typography.titleMedium, color = aura.text)
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            FORMATS.forEach { fmt ->
                                FilterChip(
                                    selected = draft.format == fmt,
                                    onClick = {
                                        onUpdateDraft { d ->
                                            val newMax = if (fmt == "aura") 22 else 9
                                            val newAuth = if (fmt != "aura" && d.authMode.startsWith("ml_kem")) "none" else d.authMode
                                            d.copy(
                                                format = fmt,
                                                level = d.level.coerceAtMost(newMax),
                                                authMode = newAuth,
                                            )
                                        }
                                    },
                                    label = {
                                        Text(
                                            text = if (fmt == "aura") ".aura (HYBR)" else ".$fmt",
                                            fontWeight = if (fmt == "aura") FontWeight.Bold else FontWeight.Medium,
                                        )
                                    },
                                )
                            }
                        }

                        Spacer(Modifier.height(4.dp))
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(s.compressionLevelHeader, color = aura.text, style = MaterialTheme.typography.titleMedium)
                            AuraPillBadge("${draft.level} / $maxLevel", aura.accent)
                        }
                        Slider(
                            value = draft.level.toFloat(),
                            onValueChange = { v -> onUpdateDraft { it.copy(level = v.roundToInt()) } },
                            valueRange = 0f..maxLevel.toFloat(),
                            steps = maxLevel - 1,
                        )
                        if (isAura) {
                            Text(
                                text = AuraFormatters.hybrProfileLabel(draft.level, s),
                                color = aura.sub,
                                fontSize = 12.sp,
                            )
                        }
                    }
                }
            }

            if (isAura) {
                item {
                    AuraSurfaceCard {
                        Column(
                            modifier = Modifier.padding(16.dp),
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Text(s.hybrEngineHeader, style = MaterialTheme.typography.titleMedium, color = aura.text)
                            auraMethods.forEach { (id, label) ->
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    RadioButton(
                                        selected = draft.method == id,
                                        onClick = { onUpdateDraft { it.copy(method = id) } },
                                    )
                                    Text(label, color = aura.text, fontSize = 13.5.sp)
                                }
                            }

                            HorizontalDivider(color = aura.line, thickness = 0.5.dp)

                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(s.dedupTitle, color = aura.text, style = MaterialTheme.typography.titleMedium)
                                    Text(s.dedupSubtitle, color = aura.sub, fontSize = 12.sp)
                                }
                                Switch(
                                    checked = draft.dedup,
                                    onCheckedChange = { v -> onUpdateDraft { it.copy(dedup = v) } },
                                )
                            }

                            HorizontalDivider(color = aura.line, thickness = 0.5.dp)

                            Text(s.multiVolumeHeader, color = aura.text, style = MaterialTheme.typography.titleMedium)
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .horizontalScroll(rememberScrollState()),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                VOLUME_PRESETS_MB.forEach { preset ->
                                    val label = when (preset) {
                                        null -> s.singleFileOption
                                        1024L -> "1 GB"
                                        else -> "$preset MB"
                                    }
                                    FilterChip(
                                        selected = draft.volumeSizeMb == preset,
                                        onClick = { onUpdateDraft { it.copy(volumeSizeMb = preset) } },
                                        label = { Text(label) },
                                    )
                                }
                            }
                        }
                    }
                }
            }

            item {
                AuraSurfaceCard {
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Text(s.encryptionHeader, style = MaterialTheme.typography.titleMedium, color = aura.text)
                        val modes = buildList {
                            add("none" to s.noEncryption)
                            add("password" to if (isAura) s.passwordAuraOption else s.passwordAesOption)
                            if (isAura) {
                                add("ml_kem_self" to s.mlKemSelfOption)
                                add("ml_kem_recipient" to s.mlKemRecipientOption)
                            }
                        }

                        modes.forEach { (id, label) ->
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                RadioButton(
                                    selected = draft.authMode == id,
                                    onClick = { onUpdateDraft { it.copy(authMode = id) } },
                                )
                                Text(label, color = aura.text, fontSize = 13.5.sp)
                            }
                        }

                        if (draft.authMode == "password") {
                            OutlinedTextField(
                                value = draft.password,
                                onValueChange = { v -> onUpdateDraft { it.copy(password = v) } },
                                label = { Text(s.encryptionPasswordLabel) },
                                visualTransformation = PasswordVisualTransformation(),
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                            if (vaultUnlocked) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Checkbox(
                                        checked = draft.rememberInVault,
                                        onCheckedChange = { v -> onUpdateDraft { it.copy(rememberInVault = v) } },
                                    )
                                    Text(s.savePasswordInVault, color = aura.sub, fontSize = 13.sp)
                                }
                            }
                        }

                        if (draft.authMode == "ml_kem_self" || draft.authMode == "ml_kem_recipient") {
                            if (!vaultUnlocked) {
                                Text(s.unlockVaultToPickKey, color = aura.warn, fontSize = 13.sp)
                                OutlinedButton(onClick = onOpenVaultTab) {
                                    Text(s.openVaultBtn)
                                }
                            } else {
                                val matchingKeys = if (draft.authMode == "ml_kem_self") {
                                    vaultKeys.filter { it.hasPrivate }
                                } else {
                                    vaultKeys
                                }
                                if (matchingKeys.isEmpty()) {
                                    Text(s.noMatchingKeys, color = aura.warn, fontSize = 13.sp)
                                } else {
                                    matchingKeys.forEach { key ->
                                        val selected = draft.selectedKeyFingerprint == key.fingerprint
                                        Surface(
                                            onClick = {
                                                onUpdateDraft { it.copy(selectedKeyFingerprint = key.fingerprint) }
                                            },
                                            shape = RoundedCornerShape(12.dp),
                                            color = if (selected) aura.accentWash else aura.raised,
                                            modifier = Modifier.fillMaxWidth(),
                                        ) {
                                            Row(
                                                modifier = Modifier.padding(12.dp),
                                                verticalAlignment = Alignment.CenterVertically,
                                            ) {
                                                Icon(
                                                    if (key.hasPrivate) Icons.Rounded.VpnKey else Icons.Rounded.Public,
                                                    null,
                                                    tint = aura.good,
                                                    modifier = Modifier.size(18.dp),
                                                )
                                                Spacer(Modifier.width(10.dp))
                                                Column(modifier = Modifier.weight(1f)) {
                                                    Text(key.label, color = aura.text, fontWeight = FontWeight.SemiBold)
                                                    Text(
                                                        AuraFormatters.shortFingerprint(key.fingerprint),
                                                        color = aura.muted,
                                                        fontSize = 11.sp,
                                                        fontFamily = FontFamily.Monospace,
                                                    )
                                                }
                                                if (selected) {
                                                    Icon(Icons.Rounded.CheckCircle, null, tint = aura.accent)
                                                }
                                            }
                                        }
                                    }
                                }
                                if (draft.authMode == "ml_kem_recipient") {
                                    Text(s.recipientOnlyWarning, color = aura.warn, fontSize = 12.sp)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
