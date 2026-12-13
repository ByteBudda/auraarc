#!/usr/bin/env bash
set -euo pipefail

# Builds `libaura_mobile_jni.so` (Aura Codec HYBR + AuraArc Core + ML-KEM-768 Vault)
# for Android ABIs into `app/src/main/jniLibs/<abi>/libaura_mobile_jni.so`.
#
# Requirements:
#   - Rust toolchain (1.85+) with Android targets installed:
#       rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
#   - cargo-ndk (`cargo install cargo-ndk`)
#   - ANDROID_NDK_HOME pointing to Android NDK r26+

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUST_DIR="$ROOT_DIR/rust"
JNI_OUT="$ROOT_DIR/app/src/main/jniLibs"

if ! command -v cargo-ndk >/dev/null 2>&1; then
  echo "Error: cargo-ndk is not installed. Run: cargo install cargo-ndk" >&2
  exit 1
fi

if [ -z "${ANDROID_NDK_HOME:-}" ]; then
  echo "Warning: ANDROID_NDK_HOME is not set; cargo-ndk will attempt auto-detection." >&2
fi

mkdir -p "$JNI_OUT"

echo "==> Building aura-mobile-jni for arm64-v8a, armeabi-v7a, x86_64 (API 26+)..."
cd "$RUST_DIR"
cargo ndk \
  -t arm64-v8a \
  -t armeabi-v7a \
  -t x86_64 \
  --platform 26 \
  -o "$JNI_OUT" \
  build -p aura-mobile-jni --release

echo "==> Built native libraries:"
find "$JNI_OUT" -name "*.so" -exec ls -lh {} \;
