#!/bin/sh
# Prepares the host for android/build.sh on a standard Linux x86_64 machine
# (used by GitHub Actions; Termux users: see README — the SDK/NDK host tools
# are x86_64 binaries, so most steps do not apply there).
#
# Pins: JDK 17 (checked only), platforms;android-36, build-tools;36.0.0,
# NDK 27.2.12479018, Rust targets aarch64-linux-android / x86_64-linux-android,
# cargo-ndk 4.1.2.
set -eu

ANDROID_PLATFORM=${ANDROID_PLATFORM:-36}
BUILD_TOOLS=${BUILD_TOOLS:-36.0.0}
NDK_VERSION=${NDK_VERSION:-27.2.12479018}
CARGO_NDK_VERSION=${CARGO_NDK_VERSION:-4.1.2}

if [ -z "${ANDROID_HOME:-}" ]; then
    if [ -d "$HOME/android-sdk" ]; then ANDROID_HOME="$HOME/android-sdk";
    elif [ -d "$HOME/Android/Sdk" ]; then ANDROID_HOME="$HOME/Android/Sdk"; fi
fi
[ -n "${ANDROID_HOME:-}" ] && [ -d "$ANDROID_HOME" ] || {
    echo "error: ANDROID_HOME not set and no SDK found at ~/android-sdk or ~/Android/Sdk" >&2; exit 1; }
export ANDROID_HOME

command -v javac >/dev/null || { echo "error: javac (JDK 17+) not found" >&2; exit 1; }
java -version 2>&1 | head -1

SDKMANAGER="$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager"
[ -x "$SDKMANAGER" ] || { echo "error: sdkmanager not found at $SDKMANAGER" >&2; exit 1; }
yes | "$SDKMANAGER" --licenses >/dev/null 2>&1 || true
"$SDKMANAGER" "platforms;android-$ANDROID_PLATFORM" "build-tools;$BUILD_TOOLS" "ndk;$NDK_VERSION"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/$NDK_VERSION"

command -v cargo >/dev/null || { echo "error: cargo not found (install Rust first)" >&2; exit 1; }
if command -v rustup >/dev/null 2>&1; then
    rustup target add aarch64-linux-android x86_64-linux-android
else
    echo "warning: rustup not found; skipping Rust target install (ensure the android stdlib is present)" >&2
fi
cargo ndk --version >/dev/null 2>&1 || cargo install cargo-ndk --version "$CARGO_NDK_VERSION" --locked

echo "Android build environment ready:"
echo "  ANDROID_HOME=$ANDROID_HOME"
echo "  ANDROID_NDK_HOME=$ANDROID_NDK_HOME"
echo "  platform: android-$ANDROID_PLATFORM, build-tools: $BUILD_TOOLS, cargo-ndk: $CARGO_NDK_VERSION"
