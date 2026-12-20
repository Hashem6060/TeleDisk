#!/usr/bin/env bash
# Builds the Rust engine for Android into app/src/main/jniLibs (needs cargo-ndk and the Android NDK).
# Usage: android/build-native.sh [debug]
set -euo pipefail
cd "$(dirname "$0")/.."
perfil=(--release)
[ "${1:-}" = debug ] && perfil=()
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target-android}" cargo ndk -t arm64-v8a -t x86_64 -P 26 \
  -o android/app/src/main/jniLibs build "${perfil[@]}" -p teledisk-android
