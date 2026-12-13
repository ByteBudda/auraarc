package com.aura.files.ui.screens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.ArrowBack
import androidx.compose.material.icons.automirrored.rounded.OpenInNew
import androidx.compose.material.icons.automirrored.rounded.WrapText
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

private const val MAX_EDITOR_BYTES = 4 * 1024 * 1024L // 4 MiB safety limit

@Composable
fun TextEditorScreen(
    path: String,
    readOnly: Boolean,
    onClose: () -> Unit,
    onSaved: (String) -> Unit,
    onOpenExternally: (String) -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    val scope = rememberCoroutineScope()
    val file = remember(path) { File(path) }

    var loading by remember(path) { mutableStateOf(true) }
    var loadError by remember(path) { mutableStateOf<String?>(null) }
    var truncated by remember(path) { mutableStateOf(false) }
    var originalText by remember(path) { mutableStateOf("") }
    var text by remember(path) { mutableStateOf("") }
    var saving by remember { mutableStateOf(false) }

    var wordWrap by remember { mutableStateOf(true) }
    var monospace by remember { mutableStateOf(isCodeExtension(file.extension.lowercase())) }
    var showSearch by remember { mutableStateOf(false) }
    var searchQuery by remember { mutableStateOf("") }
    var showDiscardDialog by remember { mutableStateOf(false) }

    val effectiveReadOnly = readOnly || truncated || !file.canWrite()
    val isModified = !effectiveReadOnly && text != originalText

    val matchCount = remember(text, searchQuery) {
        if (searchQuery.isEmpty()) 0
        else {
            var count = 0
            var idx = text.indexOf(searchQuery, 0, ignoreCase = true)
            while (idx >= 0) {
                count++
                idx = text.indexOf(searchQuery, idx + searchQuery.length, ignoreCase = true)
            }
            count
        }
    }

    LaunchedEffect(path) {
        loading = true
        loadError = null
        withContext(Dispatchers.IO) {
            runCatching {
                val len = file.length()
                if (len > MAX_EDITOR_BYTES) {
                    truncated = true
                    val buf = ByteArray(MAX_EDITOR_BYTES.toInt())
                    file.inputStream().use { inp ->
                        val n = inp.read(buf)
                        String(buf, 0, n.coerceAtLeast(0), Charsets.UTF_8)
                    }
                } else {
                    truncated = false
                    file.readText(Charsets.UTF_8)
                }
            }
        }.onSuccess { content ->
            originalText = content
            text = content
            loading = false
        }.onFailure { err ->
            loadError = err.message ?: s.readFileError
            loading = false
        }
    }

    fun requestExit() {
        if (isModified) showDiscardDialog = true else onClose()
    }

    fun saveNow() {
        if (effectiveReadOnly || saving) return
        saving = true
        scope.launch {
            val res = withContext(Dispatchers.IO) {
                runCatching { file.writeText(text, Charsets.UTF_8) }
            }
            saving = false
            res.onSuccess {
                originalText = text
                onSaved(s.savedToast(file.name))
            }.onFailure { err ->
                onSaved(s.saveErrorToast(err.message ?: ""))
            }
        }
    }

    BackHandler { requestExit() }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(aura.bg)
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding(),
    ) {
        // Minimal clean top toolbar
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(aura.side)
                .padding(horizontal = 6.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconButton(onClick = { requestExit() }) {
                Icon(Icons.AutoMirrored.Rounded.ArrowBack, s.back, tint = aura.text)
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = file.name + if (isModified) " •" else "",
                    color = aura.text,
                    style = MaterialTheme.typography.titleMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = buildString {
                        append(if (effectiveReadOnly) s.readOnlyMode else s.editingMode)
                        if (truncated) append(s.truncated4Mb)
                    },
                    color = if (isModified) aura.accent else aura.sub,
                    fontSize = 11.5.sp,
                    maxLines = 1,
                )
            }
            IconButton(onClick = { showSearch = !showSearch }) {
                Icon(
                    Icons.Rounded.Search,
                    s.search,
                    tint = if (showSearch) aura.accent else aura.sub,
                    modifier = Modifier.size(20.dp),
                )
            }
            IconButton(onClick = { wordWrap = !wordWrap }) {
                Icon(
                    Icons.AutoMirrored.Rounded.WrapText,
                    "Word wrap",
                    tint = if (wordWrap) aura.accent else aura.muted,
                    modifier = Modifier.size(20.dp),
                )
            }
            IconButton(onClick = { monospace = !monospace }) {
                Icon(
                    Icons.Rounded.Code,
                    "Monospace",
                    tint = if (monospace) aura.accent else aura.muted,
                    modifier = Modifier.size(20.dp),
                )
            }
            if (!effectiveReadOnly) {
                IconButton(
                    onClick = { saveNow() },
                    enabled = isModified && !saving,
                ) {
                    Icon(
                        Icons.Rounded.Save,
                        s.save,
                        tint = if (isModified) aura.accent else aura.muted,
                    )
                }
            } else {
                IconButton(onClick = { onOpenExternally(path) }) {
                    Icon(Icons.AutoMirrored.Rounded.OpenInNew, s.openWithExternalAction, tint = aura.sub)
                }
            }
        }

        if (showSearch) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(aura.side)
                    .padding(horizontal = 14.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    value = searchQuery,
                    onValueChange = { searchQuery = it },
                    placeholder = { Text(s.findInTextHint) },
                    singleLine = true,
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.weight(1f),
                )
                if (searchQuery.isNotEmpty()) {
                    Text(
                        text = s.matchesCount(matchCount),
                        color = if (matchCount > 0) aura.good else aura.muted,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }

        HorizontalDivider(thickness = 0.5.dp, color = aura.line)

        // Editor Body
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
        ) {
            when {
                loading -> {
                    CircularProgressIndicator(
                        modifier = Modifier.align(Alignment.Center),
                        color = aura.accent,
                    )
                }
                loadError != null -> {
                    Column(
                        modifier = Modifier
                            .align(Alignment.Center)
                            .padding(24.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Icon(Icons.Rounded.ErrorOutline, null, tint = aura.bad, modifier = Modifier.size(40.dp))
                        Text(loadError!!, color = aura.text)
                        FilledTonalButton(onClick = { onOpenExternally(path) }) {
                            Text(s.openWithExternalAction)
                        }
                    }
                }
                else -> {
                    val vScroll = rememberScrollState()
                    val hScroll = rememberScrollState()
                    val editorMod = Modifier
                        .fillMaxSize()
                        .verticalScroll(vScroll)
                        .let { if (!wordWrap) it.horizontalScroll(hScroll) else it }
                        .padding(16.dp)

                    BasicTextField(
                        value = text,
                        onValueChange = { if (!effectiveReadOnly) text = it },
                        readOnly = effectiveReadOnly,
                        textStyle = TextStyle(
                            color = aura.text,
                            fontSize = if (monospace) 13.5.sp else 15.sp,
                            lineHeight = if (monospace) 20.sp else 22.sp,
                            fontFamily = if (monospace) FontFamily.Monospace else FontFamily.SansSerif,
                        ),
                        cursorBrush = SolidColor(aura.accent),
                        modifier = editorMod,
                    )
                }
            }
        }

        // Clean Status Strip
        HorizontalDivider(thickness = 0.5.dp, color = aura.line)
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(aura.side)
                .padding(horizontal = 16.dp, vertical = 7.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            val lineCount = remember(text) { if (text.isEmpty()) 0 else text.count { it == '\n' } + 1 }
            Text(
                text = s.lineCharStats(lineCount, text.length),
                color = aura.sub,
                fontSize = 11.5.sp,
            )
            Text(
                text = "UTF-8  ·  ${AuraFormatters.formatBytes(text.toByteArray().size.toLong())}",
                color = aura.muted,
                fontSize = 11.5.sp,
            )
        }
    }

    if (showDiscardDialog) {
        AlertDialog(
            onDismissRequest = { showDiscardDialog = false },
            title = { Text(s.unsavedChangesTitle) },
            text = { Text(s.unsavedChangesMsg(file.name)) },
            confirmButton = {
                Button(onClick = {
                    showDiscardDialog = false
                    saveNow()
                    onClose()
                }) { Text(s.save) }
            },
            dismissButton = {
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    TextButton(onClick = { showDiscardDialog = false }) { Text(s.cancel) }
                    TextButton(onClick = {
                        showDiscardDialog = false
                        onClose()
                    }) { Text(s.dontSaveBtn, color = aura.bad) }
                }
            },
        )
    }
}

private fun isCodeExtension(ext: String): Boolean = ext in setOf(
    "rs", "kt", "kts", "java", "c", "h", "cpp", "hpp", "py", "js", "ts", "tsx",
    "json", "xml", "yaml", "yml", "toml", "sh", "html", "css", "sql", "gradle",
    "properties", "ini", "cfg", "conf", "log",
)
