package com.aura.files

import com.aura.files.nativecore.ApiEnvelope
import com.aura.files.nativecore.CodecInfo
import com.aura.files.nativecore.CompressRequest
import com.aura.files.ui.i18n.AppLanguage
import com.aura.files.ui.i18n.AuraI18n
import com.aura.files.ui.theme.AuraFormatters
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class AuraModelsTest {
    private val json = Json { ignoreUnknownKeys = true; encodeDefaults = true }

    @Test
    fun formatBytesStandardUnitsAndProfiles() {
        assertEquals("512 B", AuraFormatters.formatBytes(512))
        assertEquals("1.0 KB", AuraFormatters.formatBytes(1024))
        assertEquals("1.00 MB", AuraFormatters.formatBytes(1024L * 1024L))
        assertEquals("2.00 GB", AuraFormatters.formatBytes(2L * 1024L * 1024L * 1024L))
        assertTrue(AuraFormatters.hybrProfileLabel(22).contains("L9"))
    }

    @Test
    fun all18LanguagesLoadAndFormatCleanly() {
        assertEquals(18, AppLanguage.supportedLanguages.size)
        val assetsDir = File("src/main/assets/i18n")
        assertTrue("Expected assets/i18n dir at ${assetsDir.absolutePath}", assetsDir.isDirectory)

        for (lang in AppLanguage.supportedLanguages) {
            val file = File(assetsDir, "${lang.code}.json")
            assertTrue("Missing translation file for ${lang.code}", file.isFile)
            val s = AuraI18n.loadFromJson(file.readText(Charsets.UTF_8))
            assertTrue(s.tabHome.isNotBlank())
            assertTrue(s.tabFiles.isNotBlank())
            assertTrue(s.tabVault.isNotBlank())
            assertTrue(s.tabSettings.isNotBlank())
            val stats = s.archiveStatsLine("AURA", 5, "10.00 MB", "4.20 MB", 42.0)
            assertFalse("Unreplaced placeholder in ${lang.code}: $stats", stats.contains("{0}"))
            assertTrue(stats.contains("AURA"))
            assertTrue(stats.contains("42.0"))
            val created = s.toastArchiveCreated("backup.aura", 3, 250L)
            assertFalse("Unreplaced placeholder in ${lang.code}: $created", created.contains("{0}"))
            assertTrue(created.contains("backup.aura"))
        }
        assertTrue(AuraI18n.isRtl(AppLanguage.Arabic))
        assertFalse(AuraI18n.isRtl(AppLanguage.English))
    }

    @Test
    fun serializeCompressRequestMatchesRustSchema() {
        val req = CompressRequest(
            sources = listOf("/storage/emulated/0/Download/test.pdf"),
            outputPath = "/storage/emulated/0/Download/out.aura",
            format = "aura",
            level = 9,
            method = "hybr",
            dedup = true,
            authMode = "ml_kem_self",
            keyFingerprint = "abcdef1234567890",
        )
        val encoded = json.encodeToString(CompressRequest.serializer(), req)
        assertTrue(encoded.contains("\"output_path\""))
        assertTrue(encoded.contains("\"auth_mode\":\"ml_kem_self\""))
        assertTrue(encoded.contains("\"key_fingerprint\":\"abcdef1234567890\""))
    }

    @Test
    fun decodeCodecInfoEnvelope() {
        val sample = """
            {"ok":true,"data":{
              "engine_version":"0.3.1",
              "hybr_magic":"HYBR",
              "hybr_format_version":5,
              "codecs":["RAW","ZSTD","rANS-O0","rANS-O1","tANS"],
              "transforms":["Split-LZ","BCJ2"],
              "fastcdc_min_kb":16,"fastcdc_avg_kb":64,"fastcdc_max_kb":256,
              "fec_max_shards":255,
              "encryption_modes":["ML-KEM-768"],
              "read_formats":["aura","7z","zip"],
              "write_formats":["aura","7z","zip"]
            }}
        """.trimIndent()
        val env = json.decodeFromString(ApiEnvelope.serializer(CodecInfo.serializer()), sample)
        assertTrue(env.ok)
        assertEquals("HYBR", env.data?.hybrMagic)
        assertEquals(5, env.data?.hybrFormatVersion)
    }
}
