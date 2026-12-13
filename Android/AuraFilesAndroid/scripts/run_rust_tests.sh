#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR/rust"

echo "==> Running aura-mobile-jni integration tests (Aura Codec HYBR + AuraArc Core + ML-KEM Vault)..."
cargo test -p aura-mobile-jni -- --nocapture

echo "==> Running aura-codec unit tests (release profile for DP-LZ speed)..."
cargo test -p aura-codec --lib --release

echo "==> All Rust tests passed!"
