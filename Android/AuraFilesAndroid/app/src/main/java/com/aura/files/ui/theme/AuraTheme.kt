package com.aura.files.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.sp
import com.aura.files.ui.i18n.AppLanguage
import com.aura.files.ui.i18n.AuraI18n
import com.aura.files.ui.i18n.LocalAuraStrings

/**
 * Refined Obsidian Dark / Pure Paper Light color system for AuraFiles.
 * Uses clean tonal surface separation and whisper-thin hairlines rather than
 * heavy wireframe borders around every element.
 */
@Immutable
data class AuraColors(
    val bg: Color,
    val side: Color,
    val panel: Color,
    val raised: Color,
    val line: Color,
    val text: Color,
    val sub: Color,
    val muted: Color,
    val accent: Color,
    val accentHover: Color,
    val accentWash: Color,
    val accentText: Color,
    val folderTint: Color,
    val good: Color,
    val warn: Color,
    val bad: Color,
    val isDark: Boolean,
)

val AuraDarkColors = AuraColors(
    bg = Color(0xFF0C0E12),
    side = Color(0xFF11141A),
    panel = Color(0xFF161A22),
    raised = Color(0xFF1F242E),
    line = Color(0xFF262C38),
    text = Color(0xFFF2F4F8),
    sub = Color(0xFF939DAD),
    muted = Color(0xFF636D7E),
    accent = Color(0xFF4C8DFF),
    accentHover = Color(0xFF3B7BF2),
    accentWash = Color(0xFF172744),
    accentText = Color(0xFFD6E6FF),
    folderTint = Color(0xFFE5A93C),
    good = Color(0xFF34C785),
    warn = Color(0xFFF0A742),
    bad = Color(0xFFF0646F),
    isDark = true,
)

val AuraLightColors = AuraColors(
    bg = Color(0xFFFFFFFF),
    side = Color(0xFFF7F8FA),
    panel = Color(0xFFF3F5F8),
    raised = Color(0xFFE9EDF4),
    line = Color(0xFFE5E9F0),
    text = Color(0xFF12161F),
    sub = Color(0xFF5D6676),
    muted = Color(0xFF8C95A6),
    accent = Color(0xFF2563EB),
    accentHover = Color(0xFF1D4ED8),
    accentWash = Color(0xFFE8F0FE),
    accentText = Color(0xFF1D4ED8),
    folderTint = Color(0xFFD48817),
    good = Color(0xFF15803D),
    warn = Color(0xFFB45309),
    bad = Color(0xFFDC2626),
    isDark = false,
)

val LocalAuraColors = staticCompositionLocalOf { AuraDarkColors }

private val AuraTypography = Typography(
    headlineSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Bold,
        fontSize = 24.sp,
        lineHeight = 30.sp,
        letterSpacing = (-0.4).sp,
    ),
    titleLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 18.sp,
        lineHeight = 24.sp,
        letterSpacing = (-0.2).sp,
    ),
    titleMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Medium,
        fontSize = 15.sp,
        lineHeight = 20.sp,
    ),
    bodyLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 15.sp,
        lineHeight = 21.sp,
    ),
    bodyMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 13.sp,
        lineHeight = 18.sp,
        fontFeatureSettings = "tnum",
    ),
    labelMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Medium,
        fontSize = 12.sp,
        lineHeight = 16.sp,
        fontFeatureSettings = "tnum",
    ),
    labelSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Medium,
        fontSize = 11.sp,
        lineHeight = 14.sp,
        fontFeatureSettings = "tnum",
    ),
)

@Composable
fun AuraFilesTheme(
    darkTheme: Boolean,
    language: AppLanguage = AppLanguage.System,
    content: @Composable () -> Unit,
) {
    val aura = if (darkTheme) AuraDarkColors else AuraLightColors
    val strings = AuraI18n.resolve(language)
    val m3Scheme = if (darkTheme) {
        darkColorScheme(
            primary = aura.accent,
            onPrimary = Color.White,
            primaryContainer = aura.accentWash,
            onPrimaryContainer = aura.accentText,
            secondary = aura.good,
            onSecondary = Color(0xFF0C0E12),
            background = aura.bg,
            onBackground = aura.text,
            surface = aura.panel,
            onSurface = aura.text,
            surfaceVariant = aura.raised,
            onSurfaceVariant = aura.sub,
            outline = aura.line,
            outlineVariant = aura.line,
            error = aura.bad,
            onError = Color.White,
        )
    } else {
        lightColorScheme(
            primary = aura.accent,
            onPrimary = Color.White,
            primaryContainer = aura.accentWash,
            onPrimaryContainer = aura.accentText,
            secondary = aura.good,
            onSecondary = Color.White,
            background = aura.bg,
            onBackground = aura.text,
            surface = aura.panel,
            onSurface = aura.text,
            surfaceVariant = aura.raised,
            onSurfaceVariant = aura.sub,
            outline = aura.line,
            outlineVariant = aura.line,
            error = aura.bad,
            onError = Color.White,
        )
    }

    val layoutDir = if (AuraI18n.isRtl(language)) LayoutDirection.Rtl else LayoutDirection.Ltr

    CompositionLocalProvider(
        LocalAuraColors provides aura,
        LocalAuraStrings provides strings,
        LocalLayoutDirection provides layoutDir,
    ) {
        MaterialTheme(
            colorScheme = m3Scheme,
            typography = AuraTypography,
            content = content,
        )
    }
}
