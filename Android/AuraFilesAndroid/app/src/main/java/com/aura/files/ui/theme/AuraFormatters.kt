package com.aura.files.ui.theme

import com.aura.files.ui.i18n.AuraStrings
import com.aura.files.ui.i18n.EnglishStrings
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

object AuraFormatters {
    private val dateFmt: DateTimeFormatter =
        DateTimeFormatter.ofPattern("dd.MM.yyyy HH:mm", Locale.getDefault())
    private val zoneId: ZoneId = ZoneId.systemDefault()

    /**
     * Familiar human-readable file size units: B, KB, MB, GB, TB.
     */
    fun formatBytes(bytes: Long): String {
        if (bytes < 0) return "0 B"
        val kb = 1024.0
        val mb = kb * 1024.0
        val gb = mb * 1024.0
        val tb = gb * 1024.0
        return when {
            bytes < 1024L -> "$bytes B"
            bytes < 1024L * 1024L -> String.format(Locale.US, "%.1f KB", bytes / kb)
            bytes < 1024L * 1024L * 1024L -> String.format(Locale.US, "%.2f MB", bytes / mb)
            bytes < 1024L * 1024L * 1024L * 1024L -> String.format(Locale.US, "%.2f GB", bytes / gb)
            else -> String.format(Locale.US, "%.2f TB", bytes / tb)
        }
    }

    fun formatDate(unixSeconds: Long?): String {
        if (unixSeconds == null || unixSeconds <= 0L) return "—"
        return Instant.ofEpochSecond(unixSeconds).atZone(zoneId).format(dateFmt)
    }

    fun formatCategoryName(category: String, s: AuraStrings = EnglishStrings): String = when (category) {
        "archives" -> s.catArchives
        "documents" -> s.catDocuments
        "images" -> s.catImages
        "video" -> s.catVideo
        "audio" -> s.catAudio
        "apk" -> s.catApk
        "code" -> s.catCode
        else -> s.catOther
    }

    fun hybrProfileLabel(level: Int, s: AuraStrings = EnglishStrings): String = when {
        level <= 0 -> s.hybrLevelStore
        level <= 3 -> s.hybrLevelFast
        level <= 8 -> s.hybrLevelBalanced
        level <= 13 -> s.hybrLevelOptimal
        level <= 18 -> s.hybrLevelHigh
        else -> s.hybrLevelUltra
    }

    fun shortFingerprint(fp: String): String {
        if (fp.length <= 16) return fp
        return "${fp.take(8)}…${fp.takeLast(8)}"
    }
}
