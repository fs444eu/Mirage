#!/usr/bin/env bash
# Builds Mirage for Android (arm64) and, with --install, puts it on the phone over adb.
#   ANDROID_HOME   Android SDK (default: ~/Android/Sdk)
#   ANDROID_NDK    NDK (default: newest in $ANDROID_HOME/ndk)
set -euo pipefail
cd "$(dirname "$0")"
SDK="${ANDROID_HOME:-$HOME/Android/Sdk}"
NDK="${ANDROID_NDK:-$(ls -d "$SDK"/ndk/* | sort -V | tail -1)}"
API=26
case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) HOST=windows-x86_64; EXT=.cmd; GRADLE=./gradlew.bat ;;
    Darwin) HOST=darwin-x86_64; EXT=; GRADLE=./gradlew ;;
    *) HOST=linux-x86_64; EXT=; GRADLE=./gradlew ;;
esac
BIN="$NDK/toolchains/llvm/prebuilt/$HOST/bin"
KOTLIN=app/src/main/kotlin/app/mirage/browser

export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$BIN/aarch64-linux-android$API-clang$EXT"
export CC_aarch64_linux_android="$CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"
export AR_aarch64_linux_android="$BIN/llvm-ar${EXT:+.exe}"
export WRY_ANDROID_PACKAGE=app.mirage.browser
export WRY_ANDROID_LIBRARY=mirage
export WRY_ANDROID_KOTLIN_FILES_OUT_DIR="$PWD/$KOTLIN"

cargo build -p mirage --lib --release --target aarch64-linux-android
mkdir -p app/src/main/jniLibs/arm64-v8a
cp ../../../target/aarch64-linux-android/release/libmirage.so app/src/main/jniLibs/arm64-v8a/

# Forward slashes: backslashes would be read as escapes in a .properties file.
if command -v cygpath >/dev/null; then echo "sdk.dir=$(cygpath -m "$SDK")"; else echo "sdk.dir=$SDK"; fi > local.properties
"$GRADLE" assembleRelease
APK=app/build/outputs/apk/release/app-release.apk
echo "APK: $PWD/$APK"
if [[ "${1:-}" == "--install" ]]; then
    "$SDK/platform-tools/adb" install -r "$APK"
    "$SDK/platform-tools/adb" shell am start -n app.mirage.browser/.MainActivity
fi
