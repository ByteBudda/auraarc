package com.aura.files.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.nativecore.ArchiveBindingItem
import com.aura.files.nativecore.KeyCard
import com.aura.files.nativecore.SavedPasswordItem
import com.aura.files.ui.components.AuraPillBadge
import com.aura.files.ui.components.AuraSurfaceCard
import com.aura.files.ui.components.EmptyStateView
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.state.AuraUiState
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun VaultScreen(
    state: AuraUiState,
    onCreateVault: (String) -> Unit,
    onUnlockVault: (String) -> Unit,
    onLockVault: () -> Unit,
    onChangeMasterPassword: (String) -> Unit,
    onGenerateKeypair: (label: String, notes: String, setDefault: Boolean) -> Unit,
    onPickKeyFileToImport: () -> Unit,
    onImportPublicKeyB64: (label: String, b64: String, notes: String) -> Unit,
    onSetDefaultKey: (String) -> Unit,
    onExportPublicKey: (fingerprint: String, saveToDownloads: Boolean) -> Unit,
    onExportKeypair: (fingerprint: String) -> Unit,
    onRemoveKey: (String) -> Unit,
    onRemovePassword: (Int) -> Unit,
    onClearPasswords: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val vs = state.vaultStatus
    val unlocked = vs?.unlocked == true

    var innerTab by remember { mutableIntStateOf(0) }
    var showGenerateDialog by remember { mutableStateOf(false) }
    var showImportPubDialog by remember { mutableStateOf(false) }
    var showChangePwDialog by remember { mutableStateOf(false) }
    var keyPendingDelete by remember { mutableStateOf<KeyCard?>(null) }

    Scaffold(
        containerColor = aura.bg,
        topBar = {
            TopAppBar(
                colors = TopAppBarDefaults.topAppBarColors(containerColor = aura.bg),
                title = {
                    Column {
                        Text(s.vaultScreenTitle, color = aura.text, style = MaterialTheme.typography.headlineSmall)
                        Text(
                            text = if (unlocked) "FIPS 203 ML-KEM-768 · ChaCha20-Poly1305" else "keystore.vault",
                            color = if (unlocked) aura.good else aura.muted,
                            fontSize = 11.5.sp,
                        )
                    }
                },
                actions = {
                    if (unlocked) {
                        IconButton(onClick = onPickKeyFileToImport) {
                            Icon(Icons.Rounded.FileOpen, s.importFileDesc, tint = aura.accent)
                        }
                        IconButton(onClick = { showImportPubDialog = true }) {
                            Icon(Icons.Rounded.PersonAdd, s.importPubDesc, tint = aura.accent)
                        }
                        IconButton(onClick = { showChangePwDialog = true }) {
                            Icon(Icons.Rounded.Password, s.changeMasterPwDesc, tint = aura.sub)
                        }
                        IconButton(onClick = onLockVault) {
                            Icon(Icons.Rounded.Lock, s.lockVaultDesc, tint = aura.warn)
                        }
                    }
                },
            )
        },
        floatingActionButton = {
            if (unlocked && innerTab == 0) {
                ExtendedFloatingActionButton(
                    onClick = { showGenerateDialog = true },
                    containerColor = aura.accent,
                    contentColor = Color.White,
                    icon = { Icon(Icons.Rounded.Add, null) },
                    text = { Text(s.newKeypairFab) },
                )
            }
        },
    ) { padding ->
        if (!unlocked) {
            VaultLockedView(
                exists = vs?.exists == true,
                busy = state.vaultBusy,
                onCreate = onCreateVault,
                onUnlock = onUnlockVault,
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding),
            )
        } else {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding),
            ) {
                TabRow(
                    selectedTabIndex = innerTab,
                    containerColor = aura.bg,
                    contentColor = aura.accent,
                ) {
                    Tab(
                        selected = innerTab == 0,
                        onClick = { innerTab = 0 },
                        text = { Text(s.vaultTabKeys(state.vaultKeys.size)) },
                    )
                    Tab(
                        selected = innerTab == 1,
                        onClick = { innerTab = 1 },
                        text = { Text(s.vaultTabBindings(state.vaultBindings.size)) },
                    )
                    Tab(
                        selected = innerTab == 2,
                        onClick = { innerTab = 2 },
                        text = { Text(s.vaultTabPasswords(state.vaultPasswords.size)) },
                    )
                }

                when (innerTab) {
                    0 -> VaultKeysTab(
                        keys = state.vaultKeys,
                        onSetDefault = onSetDefaultKey,
                        onExportPublic = onExportPublicKey,
                        onExportKeypair = onExportKeypair,
                        onRemove = { keyPendingDelete = it },
                        onGenerateClick = { showGenerateDialog = true },
                    )
                    1 -> VaultBindingsTab(bindings = state.vaultBindings)
                    else -> VaultPasswordsTab(
                        passwords = state.vaultPasswords,
                        onRemove = onRemovePassword,
                        onClearAll = onClearPasswords,
                    )
                }
            }
        }
    }

    if (showGenerateDialog) {
        var label by remember { mutableStateOf("") }
        var notes by remember { mutableStateOf("") }
        var setDefault by remember { mutableStateOf(state.vaultKeys.isEmpty()) }
        AlertDialog(
            onDismissRequest = { showGenerateDialog = false },
            title = { Text(s.createKeypairDialogTitle) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    OutlinedTextField(
                        value = label,
                        onValueChange = { label = it },
                        label = { Text(s.keyLabelHint) },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = notes,
                        onValueChange = { notes = it },
                        label = { Text(s.notesOptionalLabel) },
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(checked = setDefault, onCheckedChange = { setDefault = it })
                        Text(s.setDefaultCheckbox)
                    }
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        showGenerateDialog = false
                        onGenerateKeypair(label, notes, setDefault)
                    },
                    enabled = label.isNotBlank(),
                ) { Text(s.generateBtn) }
            },
            dismissButton = {
                TextButton(onClick = { showGenerateDialog = false }) { Text(s.cancel) }
            },
        )
    }

    if (showImportPubDialog) {
        var label by remember { mutableStateOf("") }
        var b64 by remember { mutableStateOf("") }
        var notes by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { showImportPubDialog = false },
            title = { Text(s.importPubKeyTitle) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    OutlinedTextField(
                        value = label,
                        onValueChange = { label = it },
                        label = { Text(s.recipientNameLabel) },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = b64,
                        onValueChange = { b64 = it },
                        label = { Text(s.pubKeyBase64Label) },
                        minLines = 3,
                        maxLines = 5,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = notes,
                        onValueChange = { notes = it },
                        label = { Text(s.notesLabel) },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        showImportPubDialog = false
                        onImportPublicKeyB64(label, b64, notes)
                    },
                    enabled = label.isNotBlank() && b64.isNotBlank(),
                ) { Text(s.importBtn) }
            },
            dismissButton = {
                TextButton(onClick = { showImportPubDialog = false }) { Text(s.cancel) }
            },
        )
    }

    if (showChangePwDialog) {
        var nextPw by remember { mutableStateOf("") }
        var confirmPw by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { showChangePwDialog = false },
            title = { Text(s.changeMasterPwTitle) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    OutlinedTextField(
                        value = nextPw,
                        onValueChange = { nextPw = it },
                        label = { Text(s.newMasterPwLabel) },
                        visualTransformation = PasswordVisualTransformation(),
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = confirmPw,
                        onValueChange = { confirmPw = it },
                        label = { Text(s.repeatNewMasterPwLabel) },
                        visualTransformation = PasswordVisualTransformation(),
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        showChangePwDialog = false
                        onChangeMasterPassword(nextPw)
                    },
                    enabled = nextPw.isNotEmpty() && nextPw == confirmPw,
                ) { Text(s.save) }
            },
            dismissButton = {
                TextButton(onClick = { showChangePwDialog = false }) { Text(s.cancel) }
            },
        )
    }

    keyPendingDelete?.let { key ->
        AlertDialog(
            onDismissRequest = { keyPendingDelete = null },
            icon = { Icon(Icons.Rounded.Warning, null, tint = aura.bad) },
            title = { Text("${s.delete} «${key.label}»?") },
            text = { Text(s.archivesBoundBadge(key.bindingCount)) },
            confirmButton = {
                Button(
                    onClick = {
                        val fp = key.fingerprint
                        keyPendingDelete = null
                        onRemoveKey(fp)
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = aura.bad),
                ) { Text(s.delete) }
            },
            dismissButton = {
                TextButton(onClick = { keyPendingDelete = null }) { Text(s.cancel) }
            },
        )
    }
}

@Composable
private fun VaultLockedView(
    exists: Boolean,
    busy: Boolean,
    onCreate: (String) -> Unit,
    onUnlock: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    var password by remember { mutableStateOf("") }
    var confirm by remember { mutableStateOf("") }

    Column(
        modifier = modifier.padding(20.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        AuraSurfaceCard(modifier = Modifier.fillMaxWidth()) {
            Column(
                modifier = Modifier.padding(22.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Box(
                    modifier = Modifier
                        .size(64.dp)
                        .clip(RoundedCornerShape(18.dp))
                        .background(aura.accentWash),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = if (exists) Icons.Rounded.Lock else Icons.Rounded.Shield,
                        contentDescription = null,
                        tint = aura.accent,
                        modifier = Modifier.size(32.dp),
                    )
                }
                Text(
                    text = if (exists) s.unlockVaultTitle else s.createVaultTitle,
                    style = MaterialTheme.typography.titleLarge,
                    color = aura.text,
                )
                Text(
                    text = s.vaultSecurityDesc,
                    style = MaterialTheme.typography.bodyMedium,
                    color = aura.sub,
                )

                OutlinedTextField(
                    value = password,
                    onValueChange = { password = it },
                    label = { Text(s.masterPasswordLabel) },
                    visualTransformation = PasswordVisualTransformation(),
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )

                if (!exists) {
                    OutlinedTextField(
                        value = confirm,
                        onValueChange = { confirm = it },
                        label = { Text(s.repeatMasterPasswordLabel) },
                        visualTransformation = PasswordVisualTransformation(),
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }

                val canSubmit = !busy && password.isNotEmpty() && (exists || password == confirm)
                Button(
                    onClick = { if (exists) onUnlock(password) else onCreate(password) },
                    enabled = canSubmit,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    if (busy) {
                        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                    } else {
                        Text(if (exists) s.unlockVaultBtn else s.createVaultBtn)
                    }
                }
            }
        }
    }
}

@Composable
private fun VaultKeysTab(
    keys: List<KeyCard>,
    onSetDefault: (String) -> Unit,
    onExportPublic: (String, Boolean) -> Unit,
    onExportKeypair: (String) -> Unit,
    onRemove: (KeyCard) -> Unit,
    onGenerateClick: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    if (keys.isEmpty()) {
        EmptyStateView(
            icon = Icons.Rounded.VpnKey,
            title = s.noKeysTitle,
            subtitle = s.noKeysSubtitle,
            actionLabel = s.createKeyBtn,
            onAction = onGenerateClick,
        )
        return
    }
    LazyColumn(
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 92.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        items(keys, key = { it.fingerprint }) { key ->
            AuraSurfaceCard {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(key.label, color = aura.text, style = MaterialTheme.typography.titleMedium)
                            Text(
                                AuraFormatters.shortFingerprint(key.fingerprint),
                                color = aura.muted,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                        if (key.isDefault) {
                            AuraPillBadge(s.defaultBadge, aura.good, Icons.Rounded.Star)
                        }
                    }

                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        AuraPillBadge(key.paramSet, aura.accent)
                        AuraPillBadge(
                            if (key.hasPrivate) s.keyRolePair else s.keyRolePubOnly,
                            if (key.hasPrivate) aura.good else aura.warn,
                        )
                        if (key.bindingCount > 0) {
                            AuraPillBadge(s.archivesBoundBadge(key.bindingCount), aura.sub)
                        }
                    }

                    if (key.notes.isNotBlank()) {
                        Text(key.notes, color = aura.sub, fontSize = 12.sp)
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (!key.isDefault && key.hasPrivate) {
                            FilledTonalButton(
                                onClick = { onSetDefault(key.fingerprint) },
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                            ) { Text(s.makeDefaultBtn, fontSize = 12.sp) }
                        }
                        FilledTonalButton(
                            onClick = { onExportPublic(key.fingerprint, true) },
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                        ) { Text(s.exportPubBtn, fontSize = 12.sp) }
                        if (key.hasPrivate) {
                            FilledTonalButton(
                                onClick = { onExportKeypair(key.fingerprint) },
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                            ) { Text(s.backupKeyBtn, fontSize = 12.sp) }
                        }
                        Spacer(Modifier.weight(1f))
                        IconButton(onClick = { onRemove(key) }) {
                            Icon(Icons.Rounded.DeleteOutline, s.delete, tint = aura.bad)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun VaultBindingsTab(bindings: List<ArchiveBindingItem>) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    if (bindings.isEmpty()) {
        EmptyStateView(
            icon = Icons.Rounded.Link,
            title = s.noBindingsTitle,
            subtitle = s.noBindingsSubtitle,
        )
        return
    }
    LazyColumn(
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        items(bindings, key = { it.archiveUid }) { b ->
            AuraSurfaceCard {
                Column(
                    modifier = Modifier.padding(14.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Text(b.lastKnownPath, color = aura.text, fontSize = 13.5.sp, fontWeight = FontWeight.Medium)
                    Text(
                        "UID: ${b.archiveUid}",
                        color = aura.muted,
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                    Text(
                        s.keyPrefix(b.keyLabel ?: AuraFormatters.shortFingerprint(b.keyFingerprint)),
                        color = aura.good,
                        fontSize = 12.sp,
                    )
                }
            }
        }
    }
}

@Composable
private fun VaultPasswordsTab(
    passwords: List<SavedPasswordItem>,
    onRemove: (Int) -> Unit,
    onClearAll: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    if (passwords.isEmpty()) {
        EmptyStateView(
            icon = Icons.Rounded.Password,
            title = s.noPasswordsTitle,
            subtitle = s.noPasswordsSubtitle,
        )
        return
    }
    LazyColumn(
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        item {
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                TextButton(onClick = onClearAll) {
                    Text(s.clearAllBtn, color = aura.bad)
                }
            }
        }
        items(passwords, key = { "${it.index}:${it.archiveId}" }) { pw ->
            AuraSurfaceCard {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(pw.lastKnownPath, color = aura.text, fontSize = 13.5.sp)
                        Text(
                            "ID: ${pw.archiveId} · ${"•".repeat(pw.passwordPreviewLen.coerceIn(4, 12))}",
                            color = aura.muted,
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                        )
                    }
                    IconButton(onClick = { onRemove(pw.index) }) {
                        Icon(Icons.Rounded.DeleteOutline, s.delete, tint = aura.bad)
                    }
                }
            }
        }
    }
}
