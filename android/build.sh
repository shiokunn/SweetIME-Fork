#!/bin/sh
# Builds the Android APK without Gradle: the Rust library (cargo-ndk, or a
# direct cargo build on Termux hosts), then aapt2, javac, d8, zipalign and
# apksigner from the Android SDK. Shell port of android/build.ps1.
#
# Output: out/SweetIME-Android.apk (or -unsigned.apk with --no-sign),
# signed with SWEET_ANDROID_KEYSTORE / SWEET_ANDROID_KEYSTORE_PASS if set,
# else the standard debug key.
#
# Usage: android/build.sh [--dictionary PATH] [--install] [--no-sign]
#
# Environment (all optional):
#   ANDROID_HOME       SDK root (default: $HOME/android-sdk, or ~/Android/Sdk)
#   ANDROID_NDK_HOME   NDK root (default: highest under $ANDROID_HOME/ndk)
#   ANDROID_API        minSdk / cargo-ndk platform (default: 29)
#   ANDROID_PLATFORM   platform version for android.jar / target SDK (default: 36)
#   BUILD_TOOLS        build-tools version (default: 36.0.0)
#   SWEET_ABIS         space-separated ABIs (default: "arm64-v8a")
#   AAPT2_BIN ZIPALIGN_BIN D8_BIN   executable overrides (e.g. Termux pkgs)
#   DICTIONARY         system.dict path (overrides --dictionary)
#
# Requirements: JDK 17+, platforms;android-<ANDROID_PLATFORM>, build-tools;<BUILD_TOOLS>,
# an NDK, Rust targets for the ABIs, cargo-ndk (Linux/CI), Mozc sources under
# third_party/mozc-data (only when --dictionary is not given).
#
# NOTE: the Android SDK's aapt2/zipalign and the NDK's clang are x86_64 host
# binaries. On a Termux (aarch64) host they cannot run directly; set
# AAPT2_BIN/ZIPALIGN_BIN to Termux-packaged equivalents and the Rust library
# is then built with the host clang (experimental path below).
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
APP="$ROOT/android/app"
BUILD="$ROOT/target/android"

DICTIONARY_FILE=${DICTIONARY:-}
INSTALL=0
NO_SIGN=0
while [ $# -gt 0 ]; do
    case "$1" in
        --dictionary) DICTIONARY_FILE=$2; shift 2 ;;
        --install) INSTALL=1; shift ;;
        --no-sign) NO_SIGN=1; shift ;;
        *) echo "error: unknown argument: $1 (try --dictionary PATH --install --no-sign)" >&2; exit 2 ;;
    esac
done

ANDROID_API=${ANDROID_API:-29}
ANDROID_PLATFORM=${ANDROID_PLATFORM:-36}
BUILD_TOOLS=${BUILD_TOOLS:-36.0.0}
ABIS=${SWEET_ABIS:-arm64-v8a}

if [ -z "${ANDROID_HOME:-}" ]; then
    if [ -d "$HOME/android-sdk" ]; then ANDROID_HOME="$HOME/android-sdk";
    elif [ -d "$HOME/Android/Sdk" ]; then ANDROID_HOME="$HOME/Android/Sdk";
    else ANDROID_HOME="$HOME/android-sdk"; fi
fi
if [ -z "${ANDROID_NDK_HOME:-}" ]; then
    for d in "$ANDROID_HOME"/ndk/*; do [ -d "$d" ] && ANDROID_NDK_HOME=$d; done
fi
[ -n "${ANDROID_NDK_HOME:-}" ] && [ -d "$ANDROID_NDK_HOME" ] || {
    echo "error: no NDK found (set ANDROID_NDK_HOME, or install one under $ANDROID_HOME/ndk)" >&2; exit 1; }

PLATFORM_JAR="$ANDROID_HOME/platforms/android-$ANDROID_PLATFORM/android.jar"
TOOLS="$ANDROID_HOME/build-tools/$BUILD_TOOLS"
[ -f "$PLATFORM_JAR" ] || { echo "error: missing $PLATFORM_JAR (install: sdkmanager 'platforms;android-$ANDROID_PLATFORM')" >&2; exit 1; }
[ -d "$TOOLS" ] || { echo "error: missing $TOOLS (install: sdkmanager 'build-tools;$BUILD_TOOLS')" >&2; exit 1; }

AAPT2_BIN=${AAPT2_BIN:-$TOOLS/aapt2};      [ -x "$AAPT2_BIN" ] || AAPT2_BIN=$(command -v aapt2 || true)
ZIPALIGN_BIN=${ZIPALIGN_BIN:-$TOOLS/zipalign}; [ -x "$ZIPALIGN_BIN" ] || ZIPALIGN_BIN=$(command -v zipalign || true)
D8_BIN=${D8_BIN:-$TOOLS/d8};               [ -x "$D8_BIN" ] || D8_BIN=$(command -v d8 || true)
APKSIGNER_BIN=$TOOLS/apksigner;            [ -x "$APKSIGNER_BIN" ] || APKSIGNER_BIN=$(command -v apksigner || true)
for t in AAPT2_BIN ZIPALIGN_BIN D8_BIN APKSIGNER_BIN; do
    eval "v=\$$t"
    [ -n "$v" ] && [ -x "$v" ] || { echo "error: $t not found/executable (got '${v:-}'). On Termux: pkg install aapt2 zipalign, or set $t explicitly." >&2; exit 1; }
done
command -v javac >/dev/null || { echo "error: javac not found (JDK 17+ required)" >&2; exit 1; }
command -v cargo >/dev/null || { echo "error: cargo not found (Rust required)" >&2; exit 1; }
command -v python3 >/dev/null || { echo "error: python3 required" >&2; exit 1; }

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
[ -n "$VERSION" ] || { echo "error: could not read version from Cargo.toml" >&2; exit 1; }
VMAJ=$(printf '%s' "$VERSION" | cut -d. -f1); VMIN=$(printf '%s' "$VERSION" | cut -d. -f2); VPAT=$(printf '%s' "$VERSION" | cut -d. -f3 | sed 's/[-+].*//')
VERSION_CODE=$(( VMAJ * 10000 + VMIN * 100 + VPAT ))

rm -rf "$BUILD"
mkdir -p "$BUILD/lib" "$BUILD/assets" "$BUILD/res/mipmap-xxxhdpi" "$BUILD/gen" "$BUILD/classes" "$BUILD/dex"
cp "$ROOT/assets/icon/sweet-ime-256.png" "$BUILD/res/mipmap-xxxhdpi/ic_launcher.png"

echo "== System dictionary"
if [ -n "$DICTIONARY_FILE" ]; then
    [ -f "$DICTIONARY_FILE" ] || { echo "error: dictionary not found: $DICTIONARY_FILE" >&2; exit 1; }
    cp "$DICTIONARY_FILE" "$BUILD/assets/system.dict"
else
    sh "$ROOT/scripts/build-dictionary.sh" "$BUILD/assets/system.dict"
fi

echo "== Rust library ($ABIS)"
export CARGO_PROFILE_RELEASE_DEBUG=0
export CARGO_PROFILE_RELEASE_STRIP=symbols
cd "$ROOT"
if cargo ndk --version >/dev/null 2>&1; then
    for abi in $ABIS; do
        cargo ndk -t "$abi" -P "$ANDROID_API" -o "$BUILD/lib" build --locked --release -p sweet-android
    done
elif [ -n "${TERMUX_VERSION:-}" ] || [ -n "${PREFIX:-}" ] && [ "${PREFIX#*termux}" != "$PREFIX" ]; then
    # Termux host: the NDK clang is an x86_64 binary and cargo-ndk is
    # unavailable, so build with the host clang for the Android target.
    # EXPERIMENTAL: linking against Termux's sysroot, not the NDK sysroot.
    echo "warning: cargo-ndk unavailable; falling back to direct cargo build with host clang (experimental Termux path)" >&2
    for abi in $ABIS; do
        case "$abi" in
            arm64-v8a) triple=aarch64-linux-android ;;
            x86_64) triple=x86_64-linux-android ;;
            *) echo "error: unsupported ABI for Termux fallback: $abi" >&2; exit 1 ;;
        esac
        linker_var="CARGO_TARGET_$(printf '%s' "$triple" | tr 'a-z-' 'A-Z_')_LINKER"
        eval "export $linker_var=${CC:-clang}"
        cargo build --locked --release -p sweet-android --target "$triple"
        mkdir -p "$BUILD/lib/$abi"
        cp "$ROOT/target/$triple/release/libsweet_android.so" "$BUILD/lib/$abi/"
    done
else
    echo "error: cargo-ndk not found. Install it: cargo install cargo-ndk --version 4.1.2 --locked" >&2
    echo "       (or run scripts/setup-android-build.sh)" >&2
    exit 1
fi

echo "== Resources"
"$AAPT2_BIN" compile --dir "$APP/res" -o "$BUILD/res-app.zip"
"$AAPT2_BIN" compile --dir "$BUILD/res" -o "$BUILD/res-icon.zip"
# -0 dict stores .dict uncompressed so it can be mmap'ed from the APK.
"$AAPT2_BIN" link -o "$BUILD/base.apk" -I "$PLATFORM_JAR" \
    --manifest "$APP/AndroidManifest.xml" \
    --min-sdk-version "$ANDROID_API" --target-sdk-version "$ANDROID_PLATFORM" \
    --version-code "$VERSION_CODE" --version-name "$VERSION" \
    -A "$BUILD/assets" -0 dict \
    --java "$BUILD/gen" "$BUILD/res-app.zip" "$BUILD/res-icon.zip"

echo "== Java"
find "$APP/src" -name '*.java' > "$BUILD/sources.txt"
find "$BUILD/gen" -name '*.java' >> "$BUILD/sources.txt"
javac --release 17 -encoding UTF-8 -classpath "$PLATFORM_JAR" -d "$BUILD/classes" @"$BUILD/sources.txt"
find "$BUILD/classes" -name '*.class' > "$BUILD/classfiles.txt"
# d8 may be a shell script (SDK) wrapping java; invoke directly.
"$D8_BIN" --release --min-api "$ANDROID_API" --lib "$PLATFORM_JAR" --output "$BUILD/dex" $(cat "$BUILD/classfiles.txt")

echo "== Package"
python3 - "$BUILD/base.apk" "$BUILD/dex/classes.dex" "$BUILD/lib" "$ROOT" <<'PYEOF'
import sys, zipfile, pathlib
apk, dex, libdir, root = sys.argv[1:5]
root = pathlib.Path(root)
with zipfile.ZipFile(apk, "a", zipfile.ZIP_DEFLATED) as z:
    z.write(dex, "classes.dex")
    for so in sorted(pathlib.Path(libdir).glob("*/*.so")):
        # Forward-slash arcnames on every platform (aapt2-on-Windows issue in build.ps1).
        z.write(so, f"lib/{so.parent.name}/{so.name}")
    for lic in ("sudachidict.txt", "gemoji.txt", "emoji-data.txt"):
        z.write(root / "assets/licenses" / lic, f"assets/licenses/{lic}")
    bad = [n for n in z.namelist() if "\\" in n]
    if bad:
        raise SystemExit(f"APK entries with a backslash: {bad}")
PYEOF
"$ZIPALIGN_BIN" -f -p 4 "$BUILD/base.apk" "$BUILD/aligned.apk"

mkdir -p "$ROOT/out"
if [ "$NO_SIGN" = 1 ]; then
    cp "$BUILD/aligned.apk" "$ROOT/out/SweetIME-Android-unsigned.apk"
    echo "APK (unsigned): $ROOT/out/SweetIME-Android-unsigned.apk"
    exit 0
fi

if [ -n "${SWEET_ANDROID_KEYSTORE:-}" ]; then
    KS=$SWEET_ANDROID_KEYSTORE; KSPASS=${SWEET_ANDROID_KEYSTORE_PASS:?SWEET_ANDROID_KEYSTORE_PASS is required with SWEET_ANDROID_KEYSTORE}
    "$APKSIGNER_BIN" sign --ks "$KS" --ks-pass env:SWEET_ANDROID_KEYSTORE_PASS --out "$ROOT/out/SweetIME-Android.apk" "$BUILD/aligned.apk"
else
    KS="$HOME/.android/debug.keystore"; KSPASS=android
    if [ ! -f "$KS" ]; then
        mkdir -p "$(dirname "$KS")"
        keytool -genkeypair -keystore "$KS" -storepass android -keypass android \
            -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
            -dname 'CN=Android Debug,O=Android,C=US'
    fi
    "$APKSIGNER_BIN" sign --ks "$KS" --ks-pass pass:android --out "$ROOT/out/SweetIME-Android.apk" "$BUILD/aligned.apk"
fi
echo "APK: $ROOT/out/SweetIME-Android.apk"
if command -v sha256sum >/dev/null 2>&1; then sha256sum "$ROOT/out/SweetIME-Android.apk"; else python3 -c 'import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest(), sys.argv[1])' "$ROOT/out/SweetIME-Android.apk"; fi

if [ "$INSTALL" = 1 ]; then adb install -r "$ROOT/out/SweetIME-Android.apk"; fi
