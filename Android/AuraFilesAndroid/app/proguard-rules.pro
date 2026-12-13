# Keep AuraNativeBridge JNI methods and callback interface
-keep class com.aura.files.nativecore.AuraNativeBridge {
    native <methods>;
}
-keep interface com.aura.files.nativecore.ProgressCallback {
    public void onProgress(java.lang.String);
}
-keep class * implements com.aura.files.nativecore.ProgressCallback {
    public void onProgress(java.lang.String);
}

# Keep kotlinx.serialization DTOs
-keepattributes *Annotation*, InnerClasses
-dontnote kotlinx.serialization.AnnotationsKt
-keepclassmembers class kotlinx.serialization.json.** {
    *** Companion;
}
-keepclasseswithmembers class kotlinx.serialization.json.** {
    kotlinx.serialization.KSerializer serializer(...);
}
-keep,includedescriptorclasses class com.aura.files.nativecore.**$$serializer { *; }
-keepclassmembers class com.aura.files.nativecore.** {
    *** Companion;
}
-keepclasseswithmembers class com.aura.files.nativecore.** {
    kotlinx.serialization.KSerializer serializer(...);
}
