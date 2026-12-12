#!/bin/sh
# Structural checks on a built APK. Usage: scripts/check-apk.sh <apk> [abi]
# Default abi: arm64-v8a. Exits non-zero on the first failed check.
set -eu

APK=${1:?usage: check-apk.sh <apk> [abi]}
ABI=${2:-arm64-v8a}
[ -f "$APK" ] || { echo "FAIL: APK not found: $APK" >&2; exit 1; }

python3 - "$APK" "$ABI" <<'PYEOF'
import sys, zipfile
apk, abi = sys.argv[1], sys.argv[2]
z = zipfile.ZipFile(apk)
names = set(z.namelist())
def need(cond, msg):
    print(("PASS " if cond else "FAIL ") + msg)
    if not cond: sys.exit(1)
need("classes.dex" in names, "classes.dex present")
need("assets/system.dict" in names, "assets/system.dict present")
info = z.getinfo("assets/system.dict")
need(info.compress_type == zipfile.ZIP_STORED,
     f"assets/system.dict stored uncompressed (compress_type={info.compress_type}, want STORED for mmap)")
need("AndroidManifest.xml" in names, "AndroidManifest.xml present")
need(any(n.startswith("META-INF/") and n.rsplit(".",1)[-1] in ("RSA","EC","SF") for n in names),
     "signature block present (META-INF/*.RSA|EC|SF)")
sos = sorted(n for n in names if n.endswith(".so"))
need(bool(sos), f"native libraries present: {sos}")
need(f"lib/{abi}/libsweet_android.so" in names, f"lib/{abi}/libsweet_android.so present")
bad = [n for n in names if "\\" in n]
need(not bad, f"no backslash entry names {bad or ''}")
for lic in ("assets/licenses/sudachidict.txt",):
    need(lic in names, f"{lic} present")
print(f"APK structure OK ({len(names)} entries, abi={abi})")
PYEOF

if command -v sha256sum >/dev/null 2>&1; then sha256sum "$APK"; fi
echo "interpreter: check-apk OK for $APK"
