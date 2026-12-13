package com.aura.files.ui.screens

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.ui.components.AuraPillBadge
import com.aura.files.ui.components.AuraSurfaceCard
import com.aura.files.ui.i18n.AppLanguage
import com.aura.files.ui.i18n.AuraI18n
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.state.AuraUiState
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors
import kotlin.math.roundToInt

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CodecLabAndSettingsScreen(
    state: AuraUiState,
    onToggleTheme: (Boolean) -> Unit,
    onChangeLanguage: (AppLanguage) -> Unit,
    onChangeDefaults: (format: String, level: Int) -> Unit,
    onPickFileForLab: () -> Unit,
    onRunHybrProbe: (path: String, level: Int) -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    var probePath by remember(state.lastHybrProbe) {
        mutableStateOf(state.lastHybrProbe?.path ?: "")
    }
    var probeLevel by remember { mutableIntStateOf(5) }
    var showLanguageSheet by remember { mutableStateOf(false) }

    Scaffold(
        containerColor = aura.bg,
        topBar = {
            TopAppBar(
                colors = TopAppBarDefaults.topAppBarColors(containerColor = aura.bg),
                title = {
                    Column {
                        Text(s.settingsTitle, color = aura.text, style = MaterialTheme.typography.headlineSmall)
                        Text(
                            text = state.codecInfo?.let {
                                "AuraCore ${it.engineVersion} · ${it.hybrMagic} v${it.hybrFormatVersion}"
                            } ?: s.engineInitStatus,
                            color = aura.sub,
                            fontSize = 12.sp,
                        )
                    }
                },
            )
        },
    ) { padding ->
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding),
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            // Appearance, Language & Defaults
            item {
                AuraSurfaceCard {
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text(s.appearanceSectionTitle, style = MaterialTheme.typography.titleMedium, color = aura.text)
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column {
                                Text(s.darkThemeTitle, color = aura.text)
                                Text(s.darkThemeSubtitle, color = aura.sub, fontSize = 12.sp)
                            }
                            Switch(checked = state.darkTheme, onCheckedChange = onToggleTheme)
                        }

                        HorizontalDivider(color = aura.line, thickness = 0.5.dp)

                        val currentLangDisplay = if (state.language == AppLanguage.System) {
                            "${s.langSystem} (${AuraI18n.effectiveLanguage(AppLanguage.System).nativeName})"
                        } else {
                            state.language.nativeName
                        }
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .clickable { showLanguageSheet = true }
                                .padding(vertical = 6.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column {
                                Text(s.languageTitle, color = aura.text)
                                Text(currentLangDisplay, color = aura.accent, fontSize = 12.5.sp, fontWeight = FontWeight.Medium)
                            }
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(4.dp),
                            ) {
                                Text("18", color = aura.muted, fontSize = 12.sp)
                                Icon(Icons.Rounded.ChevronRight, null, tint = aura.muted)
                            }
                        }

                        HorizontalDivider(color = aura.line, thickness = 0.5.dp)

                        Text(s.defaultFormatTitle, color = aura.text)
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            listOf("aura", "7z", "zip", "tar.zst", "tar.gz").forEach { fmt ->
                                FilterChip(
                                    selected = state.defaultFormat == fmt,
                                    onClick = {
                                        val clamped = if (fmt == "aura") state.defaultLevel else state.defaultLevel.coerceAtMost(9)
                                        onChangeDefaults(fmt, clamped)
                                    },
                                    label = { Text(if (fmt == "aura") ".aura (HYBR)" else ".$fmt") },
                                )
                            }
                        }

                        val maxDefLevel = if (state.defaultFormat == "aura") 22 else 9
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(s.defaultLevelTitle(state.defaultFormat), color = aura.text)
                            AuraPillBadge("${state.defaultLevel.coerceAtMost(maxDefLevel)} / $maxDefLevel", aura.accent)
                        }
                        Slider(
                            value = state.defaultLevel.coerceAtMost(maxDefLevel).toFloat(),
                            onValueChange = { v -> onChangeDefaults(state.defaultFormat, v.roundToInt()) },
                            valueRange = 0f..maxDefLevel.toFloat(),
                            steps = maxDefLevel - 1,
                        )
                    }
                }
            }

            // Live HYBR Codec Lab
            item {
                AuraSurfaceCard {
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Icon(Icons.Rounded.Science, null, tint = aura.accent)
                            Text(s.codecLabTitle, style = MaterialTheme.typography.titleMedium, color = aura.text)
                        }
                        Text(s.codecLabDesc, color = aura.sub, fontSize = 12.5.sp)

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            OutlinedTextField(
                                value = probePath,
                                onValueChange = { probePath = it },
                                label = { Text(s.deviceFilePathLabel) },
                                placeholder = { Text(s.deviceFilePathHint) },
                                singleLine = true,
                                modifier = Modifier.weight(1f),
                            )
                            FilledTonalButton(onClick = onPickFileForLab) {
                                Text(s.choose)
                            }
                        }

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(s.hybrProfileLabel(probeLevel), color = aura.text, fontWeight = FontWeight.Medium)
                            Button(
                                onClick = { onRunHybrProbe(probePath, probeLevel) },
                                enabled = probePath.isNotBlank(),
                            ) {
                                Icon(Icons.Rounded.PlayArrow, null, modifier = Modifier.size(16.dp))
                                Spacer(Modifier.width(4.dp))
                                Text(s.runBenchmarkBtn)
                            }
                        }

                        Slider(
                            value = probeLevel.toFloat(),
                            onValueChange = { probeLevel = it.roundToInt() },
                            valueRange = 1f..9f,
                            steps = 7,
                        )

                        state.lastHybrProbe?.let { res ->
                            HorizontalDivider(color = aura.line, thickness = 0.5.dp)
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                AuraPillBadge(
                                    if (res.blake3Verified) "BLAKE3 OK" else "BLAKE3 FAIL",
                                    if (res.blake3Verified) aura.good else aura.bad,
                                    Icons.Rounded.Verified,
                                )
                                AuraPillBadge(
                                    if (res.fecVerified) "RS-FEC (4+2) OK" else "FEC FAIL",
                                    if (res.fecVerified) aura.good else aura.bad,
                                    Icons.Rounded.HealthAndSafety,
                                )
                                AuraPillBadge("Ratio ${res.ratioPercent}%", aura.accent)
                            }
                            MetricRow(
                                s.sampleToCompressedLabel,
                                "${AuraFormatters.formatBytes(res.sampleBytes)} → ${AuraFormatters.formatBytes(res.compressedBytes)}",
                            )
                            MetricRow(
                                s.encodeLabel(res.hybrLevel),
                                "${s.msShort(res.encodeMs)} (${res.encodeMbS} MB/s)",
                            )
                            MetricRow(
                                s.decodeLabel,
                                "${s.msShort(res.decodeMs)} (${res.decodeMbS} MB/s)",
                            )
                            MetricRow(
                                s.fastCdcChunksLabel,
                                s.fastCdcChunksValue(res.cdcChunks, res.cdcUniqueChunks, res.cdcDedupSavingsPercent),
                            )
                            Text(
                                text = res.probeStats,
                                color = aura.muted,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                    }
                }
            }

            // Native Engine Specs
            state.codecInfo?.let { info ->
                item {
                    AuraSurfaceCard {
                        Column(
                            modifier = Modifier.padding(16.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Text(s.engineSpecTitle, style = MaterialTheme.typography.titleMedium, color = aura.text)
                            MetricRow(s.streamCodecsLabel, info.codecs.joinToString(", "))
                            MetricRow(s.hybrTransformsLabel, info.transforms.joinToString(", "))
                            MetricRow(s.fastCdcWindowLabel, "${info.fastCdcMinKb} / ${info.fastCdcAvgKb} / ${info.fastCdcMaxKb} KB")
                            MetricRow(s.rsFecLabel, s.rsFecValue(info.fecMaxShards))
                            MetricRow(s.cryptoLabel, info.encryptionModes.joinToString(" · "))
                            MetricRow(s.readFormatsLabel, info.readFormats.joinToString(", "))
                            MetricRow(s.writeFormatsLabel, info.writeFormats.joinToString(", "))
                        }
                    }
                }
            }
        }
    }

    if (showLanguageSheet) {
        ModalBottomSheet(
            onDismissRequest = { showLanguageSheet = false },
            containerColor = aura.panel,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp),
            ) {
                Text(
                    text = s.languageTitle,
                    style = MaterialTheme.typography.titleLarge,
                    color = aura.text,
                    modifier = Modifier.padding(bottom = 10.dp),
                )
                LazyColumn(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 460.dp),
                    contentPadding = PaddingValues(bottom = 28.dp),
                ) {
                    items(AppLanguage.entries, key = { it.code }) { lang ->
                        val selected = state.language == lang
                        val title = if (lang == AppLanguage.System) {
                            "${s.langSystem} (${AuraI18n.effectiveLanguage(AppLanguage.System).nativeName})"
                        } else {
                            lang.nativeName
                        }
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(12.dp))
                                .clickable {
                                    onChangeLanguage(lang)
                                    showLanguageSheet = false
                                }
                                .padding(horizontal = 12.dp, vertical = 13.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                Text(
                                    text = title,
                                    color = if (selected) aura.accent else aura.text,
                                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                                    fontSize = 15.sp,
                                )
                                if (lang != AppLanguage.System) {
                                    Text(
                                        text = lang.code.uppercase(),
                                        color = aura.muted,
                                        fontSize = 11.sp,
                                    )
                                }
                            }
                            if (selected) {
                                Icon(Icons.Rounded.Check, null, tint = aura.accent, modifier = Modifier.size(20.dp))
                            }
                        }
                        HorizontalDivider(thickness = 0.5.dp, color = aura.line.copy(alpha = 0.5f))
                    }
                }
            }
        }
    }
}

@Composable
private fun MetricRow(label: String, value: String) {
    val aura = LocalAuraColors.current
    Column(modifier = Modifier.fillMaxWidth()) {
        Text(label, fontSize = 11.5.sp, color = aura.muted, fontWeight = FontWeight.Medium)
        Text(value, fontSize = 13.sp, color = aura.text)
    }
}
