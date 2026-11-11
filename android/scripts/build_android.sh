#!/usr/bin/env bash
# Builds the Rust core for Android and then the APK.
#   scripts/build_android.sh            debug APK
#   scripts/build_android.sh release    signed release APK (needs the keystore)
#   INSTALL=1 scripts/build_android.sh  also install on the attached phone
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/.." && pwd)"
variant="${1:-debug}"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -1)}"
[ -d "$HOME/Applications/jdk-21.0.13+9" ] && export JAVA_HOME="${JAVA_HOME:-$HOME/Applications/jdk-21.0.13+9}"
cargo="${CARGO:-$HOME/.cargo/bin/cargo}"

(cd "$root" && "$cargo" ndk -t arm64-v8a -t x86_64 -P 26 -o "$here/app/src/main/jniLibs" build -p omarchy-mail-ffi --release)

cd "$here"
if [ "$variant" = release ]; then
    ./gradlew --no-daemon assembleRelease
    apk=app/build/outputs/apk/release/app-release.apk
else
    ./gradlew --no-daemon assembleDebug
    apk=app/build/outputs/apk/debug/app-debug.apk
fi
echo "Built $apk"
if [ "${INSTALL:-0}" = 1 ]; then
    "$ANDROID_HOME/platform-tools/adb" ${ANDROID_SERIAL:+-s "$ANDROID_SERIAL"} install -r "$apk"
fi
