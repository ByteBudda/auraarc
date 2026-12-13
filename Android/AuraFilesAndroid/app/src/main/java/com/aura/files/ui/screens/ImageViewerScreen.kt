package com.aura.files.ui.screens

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.ExifInterface
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.ArrowBack
import androidx.compose.material.icons.automirrored.rounded.OpenInNew
import androidx.compose.material.icons.automirrored.rounded.RotateRight
import androidx.compose.material.icons.rounded.BrokenImage
import androidx.compose.material.icons.rounded.Share
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aura.files.ui.i18n.LocalAuraStrings
import com.aura.files.ui.theme.AuraFormatters
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

private data class DecodedImage(
    val bitmap: ImageBitmap,
    val origWidth: Int,
    val origHeight: Int,
)

@Composable
fun ImageViewerScreen(
    paths: List<String>,
    initialIndex: Int,
    onClose: () -> Unit,
    onShare: (String) -> Unit,
    onOpenExternally: (String) -> Unit,
) {
    val s = LocalAuraStrings.current
    val safePaths = remember(paths) { paths.ifEmpty { emptyList() } }
    if (safePaths.isEmpty()) {
        LaunchedEffect(Unit) { onClose() }
        return
    }

    val pagerState = rememberPagerState(
        initialPage = initialIndex.coerceIn(0, safePaths.lastIndex),
        pageCount = { safePaths.size },
    )
    var showChrome by remember { mutableStateOf(true) }
    var extraRotation by remember(pagerState.currentPage) { mutableFloatStateOf(0f) }
    var currentDims by remember { mutableStateOf<Pair<Int, Int>?>(null) }

    val activePath = safePaths[pagerState.currentPage]
    val activeFile = remember(activePath) { File(activePath) }

    BackHandler { onClose() }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF050608)),
    ) {
        HorizontalPager(
            state = pagerState,
            modifier = Modifier.fillMaxSize(),
        ) { pageIdx ->
            val imgPath = safePaths[pageIdx]
            ZoomableImagePage(
                path = imgPath,
                extraRotation = if (pageIdx == pagerState.currentPage) extraRotation else 0f,
                onToggleChrome = { showChrome = !showChrome },
                onDimensionsLoaded = { w, h ->
                    if (pageIdx == pagerState.currentPage) {
                        currentDims = w to h
                    }
                },
            )
        }

        if (showChrome) {
            // Top Overlay Bar
            Row(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .background(Color.Black.copy(alpha = 0.62f))
                    .statusBarsPadding()
                    .padding(horizontal = 6.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                IconButton(onClick = onClose) {
                    Icon(Icons.AutoMirrored.Rounded.ArrowBack, s.back, tint = Color.White)
                }
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = activeFile.name,
                        color = Color.White,
                        style = MaterialTheme.typography.titleMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    val meta = buildString {
                        if (safePaths.size > 1) append("${pagerState.currentPage + 1} / ${safePaths.size}  ·  ")
                        currentDims?.let { (w, h) -> append("${w}×${h}  ·  ") }
                        append(AuraFormatters.formatBytes(activeFile.length()))
                    }
                    Text(
                        text = meta,
                        color = Color.White.copy(alpha = 0.72f),
                        fontSize = 12.sp,
                        maxLines = 1,
                    )
                }
                IconButton(onClick = { extraRotation = (extraRotation + 90f) % 360f }) {
                    Icon(Icons.AutoMirrored.Rounded.RotateRight, s.rotateDesc, tint = Color.White)
                }
                IconButton(onClick = { onShare(activePath) }) {
                    Icon(Icons.Rounded.Share, s.share, tint = Color.White)
                }
                IconButton(onClick = { onOpenExternally(activePath) }) {
                    Icon(Icons.AutoMirrored.Rounded.OpenInNew, s.openWithExternalAction, tint = Color.White)
                }
            }
        }
    }
}

@Composable
private fun ZoomableImagePage(
    path: String,
    extraRotation: Float,
    onToggleChrome: () -> Unit,
    onDimensionsLoaded: (Int, Int) -> Unit,
) {
    val s = LocalAuraStrings.current
    var decoded by remember(path) { mutableStateOf<DecodedImage?>(null) }
    var failed by remember(path) { mutableStateOf(false) }

    var scale by remember(path) { mutableFloatStateOf(1f) }
    var offset by remember(path) { mutableStateOf(Offset.Zero) }

    val transformState = rememberTransformableState { zoomChange, panChange, _ ->
        val nextScale = (scale * zoomChange).coerceIn(1f, 5f)
        scale = nextScale
        offset = if (nextScale > 1f) offset + panChange else Offset.Zero
    }

    LaunchedEffect(path) {
        decoded = null
        failed = false
        val result = withContext(Dispatchers.IO) { decodeSampledBitmapWithExif(path, maxSide = 2560) }
        if (result != null) {
            decoded = result
            onDimensionsLoaded(result.origWidth, result.origHeight)
        } else {
            failed = true
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .pointerInput(path) {
                detectTapGestures(
                    onTap = { onToggleChrome() },
                    onDoubleTap = {
                        if (scale > 1.2f) {
                            scale = 1f
                            offset = Offset.Zero
                        } else {
                            scale = 2.6f
                        }
                    },
                )
            }
            .let { mod ->
                if (scale > 1f) mod.transformable(state = transformState) else mod
            },
        contentAlignment = Alignment.Center,
    ) {
        when {
            failed -> {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(Icons.Rounded.BrokenImage, null, tint = Color.Gray, modifier = Modifier.size(48.dp))
                    Text(s.imageDecodeError, color = Color.LightGray)
                }
            }
            decoded == null -> {
                CircularProgressIndicator(color = Color.White)
            }
            else -> {
                Image(
                    bitmap = decoded!!.bitmap,
                    contentDescription = null,
                    contentScale = ContentScale.Fit,
                    modifier = Modifier
                        .fillMaxSize()
                        .transformable(state = transformState, enabled = scale > 1.01f)
                        .graphicsLayer {
                            scaleX = scale
                            scaleY = scale
                            translationX = offset.x
                            translationY = offset.y
                            rotationZ = extraRotation
                        },
                )
            }
        }
    }
}

private fun decodeSampledBitmapWithExif(path: String, maxSide: Int): DecodedImage? {
    return runCatching {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(path, bounds)
        val origW = bounds.outWidth
        val origH = bounds.outHeight
        if (origW <= 0 || origH <= 0) return null

        var sample = 1
        while ((origW / sample) > maxSide || (origH / sample) > maxSide) {
            sample *= 2
        }
        val opts = BitmapFactory.Options().apply { inSampleSize = sample }
        val raw = BitmapFactory.decodeFile(path, opts) ?: return null

        val exifAngle = runCatching {
            when (ExifInterface(path).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)) {
                ExifInterface.ORIENTATION_ROTATE_90 -> 90f
                ExifInterface.ORIENTATION_ROTATE_180 -> 180f
                ExifInterface.ORIENTATION_ROTATE_270 -> 270f
                else -> 0f
            }
        }.getOrDefault(0f)

        val finalBmp: Bitmap = if (exifAngle != 0f) {
            val m = Matrix().apply { postRotate(exifAngle) }
            Bitmap.createBitmap(raw, 0, 0, raw.width, raw.height, m, true).also {
                if (it != raw) raw.recycle()
            }
        } else {
            raw
        }

        val rotatedDims = if (exifAngle == 90f || exifAngle == 270f) origH to origW else origW to origH
        DecodedImage(finalBmp.asImageBitmap(), rotatedDims.first, rotatedDims.second)
    }.getOrNull()
}
