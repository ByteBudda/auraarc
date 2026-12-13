package com.aura.files.nativecore

/**
 * Callback invoked from native Rust threads (`aura_arc::progress::ProgressSession`)
 * while packing, unpacking, verifying, or transferring files.
 */
fun interface ProgressCallback {
    fun onProgress(progressJson: String)
}

/**
 * Direct JNI bridge to `libaura_mobile_jni.so` (Aura Codec HYBR + AuraArc Core).
 *
 * All exported native symbols correspond 1:1 to `rust/crates/aura-mobile-jni/src/lib.rs`.
 */
object AuraNativeBridge {
    @Volatile
    private var loaded: Boolean = false

    @Volatile
    var loadError: String? = null
        private set

    fun ensureLoaded(): Boolean {
        if (loaded) return true
        return synchronized(this) {
            if (loaded) return true
            try {
                System.loadLibrary("aura_mobile_jni")
                loaded = true
                loadError = null
                true
            } catch (t: Throwable) {
                loadError = t.message ?: "Failed to load libaura_mobile_jni.so"
                false
            }
        }
    }

    external fun nativeInit(appDataDir: String): String

    external fun nativeCall(command: String, payloadJson: String): String

    external fun nativeCallWithProgress(
        command: String,
        payloadJson: String,
        opId: String,
        callback: ProgressCallback?,
    ): String

    external fun nativeCancelOperation(opId: String): Boolean
}
