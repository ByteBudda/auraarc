package com.aura.files.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.nativecore.ExportedPublicKey
import com.aura.files.nativecore.FileDetails
import com.aura.files.nativecore.KeyCard
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.state.PendingArchiveAuth
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors

@Composable
fun TextInputDialog(
    title: String,
    initialValue: String = "",
    label: String,
    confirmText: String,
    onDismiss: () -> Unit,
    onConfirm: (String) -> Unit,
) {
    val s = LocalAuraStrings.current
    var value by remember { mutableStateOf(initialValue) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = {
            OutlinedTextField(
                value = value,
                onValueChange = { value = it },
                label = { Text(label) },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
        },
        confirmButton = {
            Button(
                onClick = { onConfirm(value) },
                enabled = value.isNotBlank(),
            ) {
                Text(confirmText)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(s.cancel) }
        },
    )
}

@Composable
fun ConfirmDeleteDialog(
    count: Int,
    onDismiss: () -> Unit,
    onConfirm: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    AlertDialog(
        onDismissRequest = onDismiss,
        icon = { Icon(Icons.Rounded.DeleteForever, null, tint = aura.bad) },
        title = { Text(s.deleteConfirmTitle) },
        text = { Text(s.deleteConfirmMessage(count)) },
        confirmButton = {
            Button(
                onClick = onConfirm,
                colors = ButtonDefaults.buttonColors(containerColor = aura.bad),
            ) {
                Text(s.delete)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(s.cancel) }
        },
    )
}

@Composable
fun ArchiveAuthDialog(
    pending: PendingArchiveAuth,
    vaultUnlocked: Boolean,
    vaultKeys: List<KeyCard>,
    onOpenVaultTab: () -> Unit,
    onDismiss: () -> Unit,
    onUnlockWithPassword: (password: String, rememberInVault: Boolean) -> Unit,
    onUnlockWithKey: (String) -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    var password by remember { mutableStateOf("") }
    var showPw by remember { mutableStateOf(false) }
    var rememberPw by remember { mutableStateOf(vaultUnlocked) }
    val privateKeys = remember(vaultKeys) { vaultKeys.filter { it.hasPrivate } }
    var selectedFp by remember(privateKeys) { mutableStateOf(privateKeys.firstOrNull()?.fingerprint) }

    AlertDialog(
        onDismissRequest = onDismiss,
        icon = {
            Icon(
                imageVector = if (pending.probe.isKem) Icons.Rounded.Shield else Icons.Rounded.Lock,
                contentDescription = null,
                tint = if (pending.probe.isKem) aura.good else aura.warn,
            )
        },
        title = {
            Text(if (pending.probe.isKem) s.archiveKemProtectedTitle else s.enterArchivePasswordTitle)
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                if (pending.errorMessage != null) {
                    Text(
                        text = pending.errorMessage,
                        color = aura.bad,
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
                if (pending.probe.isKem) {
                    if (!vaultUnlocked) {
                        Text(
                            text = s.kemVaultLockedMessage,
                            style = MaterialTheme.typography.bodyMedium,
                            color = aura.sub,
                        )
                        Button(
                            onClick = {
                                onDismiss()
                                onOpenVaultTab()
                            },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Icon(Icons.Rounded.VpnKey, null, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(8.dp))
                            Text(s.goToVaultBtn)
                        }
                    } else if (privateKeys.isEmpty()) {
                        Text(text = s.noPrivateKeysInVault, color = aura.warn)
                    } else {
                        Text(s.selectPrivateKeyHint, color = aura.sub)
                        privateKeys.forEach { key ->
                            val active = key.fingerprint == selectedFp
                            Surface(
                                onClick = { selectedFp = key.fingerprint },
                                shape = RoundedCornerShape(12.dp),
                                color = if (active) aura.accentWash else aura.raised,
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Column(modifier = Modifier.padding(12.dp)) {
                                    Text(key.label, color = aura.text, style = MaterialTheme.typography.titleMedium)
                                    Text(
                                        AuraFormatters.shortFingerprint(key.fingerprint),
                                        color = aura.muted,
                                        fontSize = 11.sp,
                                        fontFamily = FontFamily.Monospace,
                                    )
                                }
                            }
                        }
                    }
                } else {
                    Text(
                        text = s.formatModeLine(pending.probe.format, pending.probe.cryptoMode),
                        color = aura.sub,
                        style = MaterialTheme.typography.labelMedium,
                    )
                    OutlinedTextField(
                        value = password,
                        onValueChange = { password = it },
                        label = { Text(s.passwordLabel) },
                        singleLine = true,
                        visualTransformation = if (showPw) VisualTransformation.None else PasswordVisualTransformation(),
                        trailingIcon = {
                            IconButton(onClick = { showPw = !showPw }) {
                                Icon(
                                    if (showPw) Icons.Rounded.VisibilityOff else Icons.Rounded.Visibility,
                                    contentDescription = null,
                                )
                            }
                        },
                        modifier = Modifier.fillMaxWidth(),
                    )
                    if (vaultUnlocked) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(checked = rememberPw, onCheckedChange = { rememberPw = it })
                            Text(s.savePasswordInVault, color = aura.sub, fontSize = 13.sp)
                        }
                    }
                }
            }
        },
        confirmButton = {
            if (pending.probe.isKem) {
                if (vaultUnlocked && selectedFp != null) {
                    Button(onClick = { onUnlockWithKey(selectedFp!!) }) {
                        Text(s.openWithKeyBtn)
                    }
                }
            } else {
                Button(
                    onClick = { onUnlockWithPassword(password, rememberPw) },
                    enabled = password.isNotEmpty(),
                ) {
                    Text(s.open)
                }
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(s.cancel) }
        },
    )
}

@Composable
fun FileDetailsDialog(
    details: FileDetails,
    onDismiss: () -> Unit,
    onOpenInCodecLab: (String) -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val clipboard = LocalClipboardManager.current
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(details.entry.name) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                DetailLine(s.detailPath, details.canonicalPath)
                DetailLine(
                    s.detailSize,
                    if (details.entry.isDir) s.folder else AuraFormatters.formatBytes(details.entry.size),
                )
                DetailLine(s.detailModified, AuraFormatters.formatDate(details.entry.mtimeUnix))
                DetailLine(s.detailCategory, AuraFormatters.formatCategoryName(details.entry.category, s))
                if (details.blake3Hex != null) {
                    Spacer(Modifier.height(4.dp))
                    Text(s.blake3ChecksumLabel, style = MaterialTheme.typography.labelMedium, color = aura.accent)
                    Surface(
                        onClick = { clipboard.setText(AnnotatedString(details.blake3Hex)) },
                        shape = RoundedCornerShape(10.dp),
                        color = aura.raised,
                    ) {
                        Text(
                            text = details.blake3Hex,
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            color = aura.text,
                            modifier = Modifier.padding(10.dp),
                        )
                    }
                }
            }
        },
        confirmButton = {
            if (!details.entry.isDir) {
                Button(onClick = { onOpenInCodecLab(details.entry.path) }) {
                    Icon(Icons.Rounded.Science, null, modifier = Modifier.size(16.dp))
                    Spacer(Modifier.width(6.dp))
                    Text("HYBR Lab")
                }
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(s.close) }
        },
    )
}

@Composable
private fun DetailLine(label: String, value: String) {
    val aura = LocalAuraColors.current
    Column {
        Text(label, fontSize = 11.sp, color = aura.muted)
        Text(value, fontSize = 13.sp, color = aura.text)
    }
}

@Composable
fun ExportedPublicKeyDialog(
    exported: ExportedPublicKey,
    onDismiss: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val clipboard = LocalClipboardManager.current
    var copied by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = onDismiss,
        icon = { Icon(Icons.Rounded.Key, null, tint = aura.good) },
        title = { Text(s.pubKeyExportTitle) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("${exported.label} (${AuraFormatters.shortFingerprint(exported.fingerprint)})", color = aura.text)
                if (exported.outputPath != null) {
                    Text(s.savedToLine(exported.outputPath), fontSize = 12.sp, color = aura.good)
                }
                Surface(
                    shape = RoundedCornerShape(10.dp),
                    color = aura.raised,
                ) {
                    Text(
                        text = exported.publicKeyB64.take(240) + "…",
                        fontSize = 10.sp,
                        fontFamily = FontFamily.Monospace,
                        color = aura.sub,
                        modifier = Modifier.padding(10.dp),
                    )
                }
                Text(text = s.pubKeyShareHint, fontSize = 12.sp, color = aura.muted)
            }
        },
        confirmButton = {
            Button(
                onClick = {
                    clipboard.setText(AnnotatedString(exported.publicKeyB64))
                    copied = true
                }
            ) {
                Icon(Icons.Rounded.ContentCopy, null, modifier = Modifier.size(16.dp))
                Spacer(Modifier.width(6.dp))
                Text(if (copied) s.copiedBtn else s.copyBase64Btn)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(s.done) }
        },
    )
}
