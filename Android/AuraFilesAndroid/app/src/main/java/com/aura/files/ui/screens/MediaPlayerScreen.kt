package com.aura.files.ui.screens

import android.graphics.BitmapFactory
import android.media.MediaMetadataRetriever
import android.media.MediaPlayer
import android.net.Uri
import android.widget.VideoView
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.ArrowBack
import androidx.compose.material.icons.automirrored.rounded.OpenInNew
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.theme.LocalAuraColors
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.io.File
import java.util.Locale

private data class AudioTrackMeta(
    val title: String,
    val artist: String?,
    val album: String?,
    val artwork: ImageBitmap?,
)

@Composable
fun AudioPlayerScreen(
    paths: List<String>,
    initialIndex: Int,
    onClose: () -> Unit,
    onShare: (String) -> Unit,
    onOpenExternally: (String) -> Unit,
) {
    val aura = LocalAuraColors.current
    val s = LocalAuraStrings.current
    if (paths.isEmpty()) {
        LaunchedEffect(Unit) { onClose() }
        return
    }

    var currentIndex by remember { mutableIntStateOf(initialIndex.coerceIn(0, paths.lastIndex)) }
    val currentPath = paths[currentIndex]
    val file = remember(currentPath) { File(currentPath) }

    var meta by remember(currentPath) {
        mutableStateOf(AudioTrackMeta(file.nameWithoutExtension, null, null, null))
    }
    var isPlaying by remember { mutableStateOf(false) }
    var repeatOne by remember { mutableStateOf(false) }
    var durationMs by remember(currentPath) { mutableIntStateOf(0) }
    var positionMs by remember(currentPath) { mutableIntStateOf(0) }
    var errorMsg by remember(currentPath) { mutableStateOf<String?>(null) }

    val playerRef = remember { mutableStateOf<MediaPlayer?>(null) }

    // Load ID3 metadata & embedded cover art off the main thread
    LaunchedEffect(currentPath) {
        meta = withContext(Dispatchers.IO) { readAudioMeta(currentPath, file.nameWithoutExtension) }
    }

    // Manage MediaPlayer lifecycle per track
    DisposableEffect(currentPath) {
        errorMsg = null
        val mp = MediaPlayer()
        playerRef.value = mp
        runCatching {
            mp.setDataSource(currentPath)
            mp.setOnPreparedListener {
                durationMs = it.duration.coerceAtLeast(0)
                it.start()
                isPlaying = true
            }
            mp.setOnCompletionListener {
                if (repeatOne) {
                    it.seekTo(0)
                    it.start()
                } else if (currentIndex < paths.lastIndex) {
                    currentIndex += 1
                } else {
                    isPlaying = false
                    positionMs = durationMs
                }
            }
            mp.setOnErrorListener { _, _, _ ->
                errorMsg = s.audioUnsupportedError
                isPlaying = false
                true
            }
            mp.prepareAsync()
        }.onFailure { err ->
            errorMsg = err.message ?: s.audioPlayError
        }

        onDispose {
            playerRef.value = null
            runCatching { mp.stop() }
            runCatching { mp.release() }
        }
    }

    // Poll playback position smoothly
    LaunchedEffect(currentPath, isPlaying) {
        while (isPlaying) {
            val mp = playerRef.value
            if (mp != null) {
                runCatching { positionMs = mp.currentPosition.coerceAtLeast(0) }
            }
            delay(250)
        }
    }

    BackHandler { onClose() }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(aura.bg)
            .statusBarsPadding()
            .navigationBarsPadding(),
    ) {
        // Top bar
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 6.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconButton(onClick = onClose) {
                Icon(Icons.AutoMirrored.Rounded.ArrowBack, s.back, tint = aura.text)
            }
            Text(
                text = if (paths.size > 1) s.trackOfTotal(currentIndex + 1, paths.size) else s.audioPlayerTitle,
                color = aura.sub,
                style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.weight(1f),
            )
            IconButton(onClick = { onShare(currentPath) }) {
                Icon(Icons.Rounded.Share, s.share, tint = aura.sub)
            }
            IconButton(onClick = { onOpenExternally(currentPath) }) {
                Icon(Icons.AutoMirrored.Rounded.OpenInNew, s.openWithExternalAction, tint = aura.sub)
            }
        }

        Column(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .padding(horizontal = 28.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            // Album Artwork
            Box(
                modifier = Modifier
                    .size(240.dp)
                    .clip(RoundedCornerShape(26.dp))
                    .background(aura.panel),
                contentAlignment = Alignment.Center,
            ) {
                if (meta.artwork != null) {
                    Image(
                        bitmap = meta.artwork!!,
                        contentDescription = null,
                        contentScale = ContentScale.Crop,
                        modifier = Modifier.fillMaxSize(),
                    )
                } else {
                    Icon(
                        imageVector = Icons.Rounded.MusicNote,
                        contentDescription = null,
                        tint = aura.accent,
                        modifier = Modifier.size(84.dp),
                    )
                }
            }

            Spacer(Modifier.height(28.dp))

            Text(
                text = meta.title,
                color = aura.text,
                style = MaterialTheme.typography.headlineSmall,
                textAlign = TextAlign.Center,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Spacer(Modifier.height(6.dp))
            Text(
                text = listOfNotNull(meta.artist, meta.album).joinToString(" · ").ifBlank { file.name },
                color = aura.sub,
                style = MaterialTheme.typography.bodyMedium,
                textAlign = TextAlign.Center,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )

            errorMsg?.let { err ->
                Spacer(Modifier.height(12.dp))
                Text(err, color = aura.bad, fontSize = 13.sp, textAlign = TextAlign.Center)
            }

            Spacer(Modifier.height(30.dp))

            // Seek Slider
            val safeDuration = durationMs.coerceAtLeast(1)
            Slider(
                value = positionMs.coerceIn(0, safeDuration).toFloat(),
                onValueChange = { v ->
                    positionMs = v.toInt()
                    runCatching { playerRef.value?.seekTo(v.toInt()) }
                },
                valueRange = 0f..safeDuration.toFloat(),
                modifier = Modifier.fillMaxWidth(),
            )
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text(formatDurationMs(positionMs), color = aura.sub, fontSize = 12.sp)
                Text(formatDurationMs(durationMs), color = aura.sub, fontSize = 12.sp)
            }

            Spacer(Modifier.height(24.dp))

            // Transport controls
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                IconButton(onClick = { repeatOne = !repeatOne }) {
                    Icon(
                        Icons.Rounded.RepeatOne,
                        "Repeat",
                        tint = if (repeatOne) aura.accent else aura.muted,
                    )
                }
                IconButton(
                    onClick = { if (currentIndex > 0) currentIndex -= 1 },
                    enabled = currentIndex > 0,
                ) {
                    Icon(
                        Icons.Rounded.SkipPrevious,
                        "Previous",
                        tint = if (currentIndex > 0) aura.text else aura.muted,
                        modifier = Modifier.size(32.dp),
                    )
                }
                IconButton(onClick = {
                    val target = (positionMs - 10_000).coerceAtLeast(0)
                    positionMs = target
                    runCatching { playerRef.value?.seekTo(target) }
                }) {
                    Icon(Icons.Rounded.Replay10, "-10s", tint = aura.sub)
                }

                // Play/Pause main pill
                Surface(
                    onClick = {
                        val mp = playerRef.value ?: return@Surface
                        runCatching {
                            if (mp.isPlaying) {
                                mp.pause()
                                isPlaying = false
                            } else {
                                mp.start()
                                isPlaying = true
                            }
                        }
                    },
                    shape = CircleShape,
                    color = aura.accent,
                    modifier = Modifier.size(66.dp),
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = if (isPlaying) Icons.Rounded.Pause else Icons.Rounded.PlayArrow,
                            contentDescription = "Play/Pause",
                            tint = Color.White,
                            modifier = Modifier.size(34.dp),
                        )
                    }
                }

                IconButton(onClick = {
                    val target = (positionMs + 10_000).coerceAtMost(durationMs)
                    positionMs = target
                    runCatching { playerRef.value?.seekTo(target) }
                }) {
                    Icon(Icons.Rounded.Forward10, "+10s", tint = aura.sub)
                }
                IconButton(
                    onClick = { if (currentIndex < paths.lastIndex) currentIndex += 1 },
                    enabled = currentIndex < paths.lastIndex,
                ) {
                    Icon(
                        Icons.Rounded.SkipNext,
                        "Next",
                        tint = if (currentIndex < paths.lastIndex) aura.text else aura.muted,
                        modifier = Modifier.size(32.dp),
                    )
                }
            }
        }
    }
}

@Composable
fun VideoPlayerScreen(
    path: String,
    onClose: () -> Unit,
    onShare: (String) -> Unit,
    onOpenExternally: (String) -> Unit,
) {
    val s = LocalAuraStrings.current
    val file = remember(path) { File(path) }
    var showControls by remember { mutableStateOf(true) }
    var isPlaying by remember { mutableStateOf(true) }
    var durationMs by remember(path) { mutableIntStateOf(0) }
    var positionMs by remember(path) { mutableIntStateOf(0) }
    var errorMsg by remember(path) { mutableStateOf<String?>(null) }
    val videoViewRef = remember { mutableStateOf<VideoView?>(null) }

    LaunchedEffect(path, isPlaying) {
        while (isPlaying) {
            videoViewRef.value?.let { vv ->
                runCatching {
                    if (vv.duration > 0) durationMs = vv.duration
                    positionMs = vv.currentPosition.coerceAtLeast(0)
                }
            }
            delay(250)
        }
    }

    DisposableEffect(path) {
        onDispose {
            runCatching { videoViewRef.value?.stopPlayback() }
            videoViewRef.value = null
        }
    }

    BackHandler { onClose() }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) { showControls = !showControls },
    ) {
        AndroidView(
            factory = { ctx ->
                VideoView(ctx).apply {
                    videoViewRef.value = this
                    setVideoURI(Uri.fromFile(file))
                    setOnPreparedListener { mp ->
                        durationMs = mp.duration.coerceAtLeast(0)
                        start()
                        isPlaying = true
                    }
                    setOnCompletionListener {
                        isPlaying = false
                        showControls = true
                    }
                    setOnErrorListener { _, _, _ ->
                        errorMsg = s.videoUnsupportedError
                        isPlaying = false
                        showControls = true
                        true
                    }
                }
            },
            modifier = Modifier
                .fillMaxSize()
                .align(Alignment.Center),
        )

        errorMsg?.let { err ->
            Column(
                modifier = Modifier
                    .align(Alignment.Center)
                    .padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(err, color = Color.White, textAlign = TextAlign.Center)
                Button(onClick = { onOpenExternally(path) }) {
                    Text(s.openExternalPlayerBtn)
                }
            }
        }

        if (showControls) {
            // Top bar
            Row(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .background(Color.Black.copy(alpha = 0.6f))
                    .statusBarsPadding()
                    .padding(horizontal = 6.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                IconButton(onClick = onClose) {
                    Icon(Icons.AutoMirrored.Rounded.ArrowBack, s.back, tint = Color.White)
                }
                Text(
                    text = file.name,
                    color = Color.White,
                    style = MaterialTheme.typography.titleMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                IconButton(onClick = { onShare(path) }) {
                    Icon(Icons.Rounded.Share, s.share, tint = Color.White)
                }
                IconButton(onClick = { onOpenExternally(path) }) {
                    Icon(Icons.AutoMirrored.Rounded.OpenInNew, s.openExternalPlayerBtn, tint = Color.White)
                }
            }

            // Bottom transport overlay
            Column(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .background(Color.Black.copy(alpha = 0.65f))
                    .navigationBarsPadding()
                    .padding(horizontal = 16.dp, vertical = 10.dp),
            ) {
                val safeDur = durationMs.coerceAtLeast(1)
                Slider(
                    value = positionMs.coerceIn(0, safeDur).toFloat(),
                    onValueChange = { v ->
                        positionMs = v.toInt()
                        runCatching { videoViewRef.value?.seekTo(v.toInt()) }
                    },
                    valueRange = 0f..safeDur.toFloat(),
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(
                        text = "${formatDurationMs(positionMs)} / ${formatDurationMs(durationMs)}",
                        color = Color.White.copy(alpha = 0.85f),
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        IconButton(onClick = {
                            val t = (positionMs - 10_000).coerceAtLeast(0)
                            positionMs = t
                            runCatching { videoViewRef.value?.seekTo(t) }
                        }) {
                            Icon(Icons.Rounded.Replay10, "-10s", tint = Color.White)
                        }
                        IconButton(onClick = {
                            val vv = videoViewRef.value ?: return@IconButton
                            if (vv.isPlaying) {
                                vv.pause()
                                isPlaying = false
                            } else {
                                vv.start()
                                isPlaying = true
                            }
                        }) {
                            Icon(
                                if (isPlaying) Icons.Rounded.Pause else Icons.Rounded.PlayArrow,
                                "Play/Pause",
                                tint = Color.White,
                                modifier = Modifier.size(32.dp),
                            )
                        }
                        IconButton(onClick = {
                            val t = (positionMs + 10_000).coerceAtMost(durationMs)
                            positionMs = t
                            runCatching { videoViewRef.value?.seekTo(t) }
                        }) {
                            Icon(Icons.Rounded.Forward10, "+10s", tint = Color.White)
                        }
                    }
                }
            }
        }
    }
}

private fun readAudioMeta(path: String, fallbackTitle: String): AudioTrackMeta {
    val mmr = MediaMetadataRetriever()
    return try {
        mmr.setDataSource(path)
        val title = mmr.extractMetadata(MediaMetadataRetriever.METADATA_KEY_TITLE)
            ?.takeIf { it.isNotBlank() } ?: fallbackTitle
        val artist = mmr.extractMetadata(MediaMetadataRetriever.METADATA_KEY_ARTIST)
            ?.takeIf { it.isNotBlank() }
        val album = mmr.extractMetadata(MediaMetadataRetriever.METADATA_KEY_ALBUM)
            ?.takeIf { it.isNotBlank() }
        val artBytes = mmr.embeddedPicture
        val art = artBytes?.let { bytes ->
            runCatching { BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap() }.getOrNull()
        }
        AudioTrackMeta(title, artist, album, art)
    } catch (_: Throwable) {
        AudioTrackMeta(fallbackTitle, null, null, null)
    } finally {
        runCatching { mmr.release() }
    }
}

private fun formatDurationMs(ms: Int): String {
    val totalSec = (ms / 1000).coerceAtLeast(0)
    val h = totalSec / 3600
    val m = (totalSec % 3600) / 60
    val s = totalSec % 60
    return if (h > 0) {
        String.format(Locale.US, "%d:%02d:%02d", h, m, s)
    } else {
        String.format(Locale.US, "%02d:%02d", m, s)
    }
}
