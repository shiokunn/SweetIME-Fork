#!/bin/sh
# Builds data/system.dict from the Mozc OSS dictionary sources plus the
# pinned SudachiDict lexicon, via the sweet-dictc compiler crate.
# POSIX-sh port of scripts/build-dictionary.ps1 (+ fetch-sudachidict.ps1).
#
# Usage:
#   scripts/build-dictionary.sh <output.dict> [mozc_dictionary_oss_dir]
#
# Environment:
#   MOZC_DIR      Mozc dictionary_oss directory
#                 (default: third_party/mozc-data/src/data/dictionary_oss)
#   SUDACHI_DIR   SudachiDict destination (default: third_party/sudachidict)
#   MOZC_REF      Pinned google/mozc revision, used only for the hint below.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
OUTPUT=${1:?usage: build-dictionary.sh <output.dict> [mozc_dictionary_oss_dir]}
MOZC_DIR=${2:-${MOZC_DIR:-$ROOT/third_party/mozc-data/src/data/dictionary_oss}}
SUDACHI_DIR=${SUDACHI_DIR:-$ROOT/third_party/sudachidict}
MOZC_REF=${MOZC_REF:-1527a4cd1217cec4611cd4bc8d46f8c66ea79e6a}

if [ ! -d "$MOZC_DIR" ]; then
    echo "error: Mozc dictionary sources not found at: $MOZC_DIR" >&2
    echo "hint: check out google/mozc (sparse: src/data/dictionary_oss) at ref $MOZC_REF into third_party/mozc-data, e.g.:" >&2
    echo "  git clone --filter=blob:none --sparse https://github.com/google/mozc third_party/mozc-data" >&2
    echo "  git -C third_party/mozc-data sparse-checkout set src/data/dictionary_oss" >&2
    echo "  git -C third_party/mozc-data checkout $MOZC_REF" >&2
    exit 1
fi

# --- Fetch the pinned SudachiDict lexicon sources (mirrors fetch-sudachidict.ps1) ---
SUDACHI_VERSION=20261015
fetch_sudachi() {
    name=$1; want=$2
    zip="$SUDACHI_DIR/$name"
    csv=${name%.zip}.csv
    if [ -f "$zip" ] && [ "$(sha256sum "$zip" | cut -d' ' -f1)" = "$want" ]; then
        return 0
    fi
    echo "Downloading $name"
    url="https://sudachi.s3.ap-northeast-1.amazonaws.com/sudachidict-raw/v1/$SUDACHI_VERSION/$name"
    if command -v curl >/dev/null 2>&1; then
        curl -fL -o "$zip" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -O "$zip" "$url"
    else
        echo "error: curl or wget is required to download SudachiDict" >&2; exit 1
    fi
    got=$(sha256sum "$zip" | cut -d' ' -f1)
    if [ "$got" != "$want" ]; then
        echo "error: $name SHA-256 $got, expected $want" >&2
        rm -f "$zip"; exit 1
    fi
    csv="$SUDACHI_DIR/$csv"
}

mkdir -p "$SUDACHI_DIR"
stamp="$SUDACHI_DIR/version.txt"
all_present=1
for spec in "small_lex.zip 981b78cdc532ce058b34c76cd9acd3c9a6c771cc0ce528d7de92424b21172125" \
            "core_lex.zip e9ac06222f0ce401a0fef9b129e61e93d59e3ff395a1b037f498962ee5b8ad8b" \
            "notcore_lex.zip 16072d75abe6a048947aacbcecfe1ab65a200965a9f1ddb7ceab366348fa21f2"; do
    set -- $spec
    [ -f "$SUDACHI_DIR/${1%.zip}.csv" ] || all_present=0
done
if [ "$all_present" = 1 ] && [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$SUDACHI_VERSION" ]; then
    echo "SudachiDict $SUDACHI_VERSION is already in $SUDACHI_DIR"
else
    for spec in "small_lex.zip 981b78cdc532ce058b34c76cd9acd3c9a6c771cc0ce528d7de92424b21172125" \
                "core_lex.zip e9ac06222f0ce401a0fef9b129e61e93d59e3ff395a1b037f498962ee5b8ad8b" \
                "notcore_lex.zip 16072d75abe6a048947aacbcecfe1ab65a200965a9f1ddb7ceab366348fa21f2"; do
        set -- $spec
        fetch_sudachi "$1" "$2"
        if command -v unzip >/dev/null 2>&1; then unzip -o -q "$SUDACHI_DIR/$1" -d "$SUDACHI_DIR";
        else python3 -c 'import sys,zipfile; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])' "$SUDACHI_DIR/$1" "$SUDACHI_DIR"; fi
    done
    printf '%s\n' "$SUDACHI_VERSION" > "$stamp"
    echo "SudachiDict $SUDACHI_VERSION is in $SUDACHI_DIR"
fi

mkdir -p "$(dirname -- "$OUTPUT")"
cd "$ROOT"
cargo run --locked --release -p sweet-dictc -- "$MOZC_DIR" "$OUTPUT" "$SUDACHI_DIR"
echo "Dictionary written to $OUTPUT"
