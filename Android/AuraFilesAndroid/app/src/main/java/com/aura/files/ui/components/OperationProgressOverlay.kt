package com.aura.files.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Memory
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.aura.files.nativecore.ActiveOperation
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.theme.AuraFormatters
import com.aura.files.ui.theme.LocalAuraColors

@Composable
fun OperationProgressOverlay(
    operation: ActiveOperation,
    onCancel: () -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    Dialog(
        onDismissRequest = {},
        properties = DialogProperties(dismissOnBackPress = false, dismissOnClickOutside = false),
    ) {
        Surface(
            shape = RoundedCornerShape(22.dp),
            color = aura.panel,
            shadowElevation = 12.dp,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(
                modifier = Modifier.padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Icon(
                        imageVector = Icons.Rounded.Memory,
                        contentDescription = null,
                        tint = aura.accent,
                        modifier = Modifier.size(22.dp),
                    )
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = operation.title,
                            style = MaterialTheme.typography.titleMedium,
                            color = aura.text,
                        )
                        Text(
                            text = operation.stage.ifBlank { s.preparingStage },
                            style = MaterialTheme.typography.labelMedium,
                            color = aura.accent,
                        )
                    }
                }

                val fileFraction = if (operation.fileSize != null && operation.fileSize > 0L) {
                    (operation.fileBytesDone.toFloat() / operation.fileSize.toFloat()).coerceIn(0f, 1f)
                } else null

                if (fileFraction != null && fileFraction > 0f) {
                    LinearProgressIndicator(
                        progress = { fileFraction },
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(6.dp),
                        color = aura.accent,
                        trackColor = aura.raised,
                    )
                } else {
                    LinearProgressIndicator(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(6.dp),
                        color = aura.accent,
                        trackColor = aura.raised,
                    )
                }

                if (operation.file.isNotBlank()) {
                    Text(
                        text = operation.file,
                        color = aura.sub,
                        fontSize = 12.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = s.filesProgressLine(
                            operation.index,
                            AuraFormatters.formatBytes(operation.bytesDone + operation.fileBytesDone),
                        ),
                        color = aura.muted,
                        fontSize = 12.sp,
                    )

                    TextButton(
                        onClick = onCancel,
                        enabled = !operation.cancelling,
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.Close,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                        )
                        Spacer(Modifier.width(4.dp))
                        Text(if (operation.cancelling) s.cancellingStage else s.cancel)
                    }
                }
            }
        }
    }
}
