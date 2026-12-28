#!/usr/bin/env bash
# Builds the PC version for Windows and writes its packages into dist/:
#
#   dist/frameplayerx-pc-<version>-windows.zip  what in-app updates use
#   dist/FramePlayerX-PC-Setup-<version>.exe    the setup program, only on
#                                               Windows (tools/windows-setup.sh)
#
# Usage, on Linux or on Windows in Git Bash: tools/package-windows.sh
#
# Releases are built on Linux, where the compiler takes half the time. That
# needs clang, llvm and cargo-xwin (tools/requirements.txt, or the faster one of
# tools/build-cargo-xwin.sh), which downloads Visual C++'s and Windows' libraries
# from Microsoft, under Microsoft's licence for them, into target/xwin. On
# Windows it needs Visual Studio's C++ build tools, Python 3 and what
# tools/windows-setup.sh does.
#
# Both need FFmpeg's DLLs and the depth model, which are cross-compiled on
# Linux or in WSL (tools/build-ffmpeg.sh x86_64-windows, tools/build-depth.sh
# x86_64-windows).
set -euo pipefail
cd "$(dirname "$0")/.."
target=x86_64-pc-windows-msvc
built="${CARGO_TARGET_DIR:-$PWD/target}"
if [ "${OS:-}" = Windows_NT ]; then
  python=python
  build=(cargo build)
else
  python=python3
  build=(cargo xwin build)
  PATH="$PWD/third_party/cargo-xwin/bin:$PATH"
  # Ubuntu has LLVM's tools here, on PATH only under names with a version.
  for tool in clang llvm-ar llvm-rc; do
    command -v "$tool" > /dev/null || PATH="$PATH:$(printf '%s\n' /usr/lib/llvm-*/bin | sort -V | tail -1)"
    command -v "$tool" > /dev/null || { echo "missing $tool; install clang and llvm" >&2; exit 1; }
  done
  export XWIN_ARCH=x86_64 XWIN_CACHE_DIR="$built/xwin"
  rustup target add "$target"
fi
version="$(cargo metadata --no-deps --format-version 1 | "$python" -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="frameplayerx"))' | tr -d '\r')"
ffmpeg=third_party/ffmpeg/x86_64-windows/lib
[ -f "$ffmpeg/avcodec-61.dll" ] || { echo "missing $ffmpeg; run tools/build-ffmpeg.sh x86_64-windows" >&2; exit 1; }
depth=third_party/depth/x86_64-windows
[ -f "$depth/fpdepth.dll" ] || { echo "missing $depth; run tools/build-depth.sh x86_64-windows" >&2; exit 1; }

# As in tools/build-frame.sh.
if [ -z "${FP_OPENSUBTITLES_API_KEY:-}" ] && [ -f opensubtitles.key ]; then
  FP_OPENSUBTITLES_API_KEY=$(<opensubtitles.key)
  export FP_OPENSUBTITLES_API_KEY
fi
# What's New: the version that first shipped each change.
FP_WHATS_NEW="$(tools/whats-new.sh "$version")"
export FP_WHATS_NEW

echo "== building FramePlayerX $version for Windows"
"${build[@]}" --release --target "$target" -p frameplayerx

stage=dist/stage-windows/frameplayerx
rm -rf dist/stage-windows && mkdir -p "$stage/licenses"
cp "$built/$target/release/frameplayerx.exe" "$ffmpeg"/*.dll "$depth"/* "$stage/"
cp packaging/README-windows.txt "$stage/README.txt"
cp LICENSE NOTICE "$stage/"
cp packaging/licenses/* "$stage/licenses/"
printf '%s\n' "$version" > "$stage/VERSION"
cargo metadata --format-version 1 --filter-platform "$target" | "$python" tools/crate-licenses.py \
  > "$stage/licenses/rust-crates.txt"

# A PC may not have Visual C++'s runtime: nothing may ask for it.
if grep -qi 'vcruntime140\|msvcp140' "$stage"/*.exe "$stage"/*.dll; then
  echo "needs the Visual C++ runtime" >&2
  exit 1
fi
# Without its icon and version it would still build.
"$python" - "$stage/frameplayerx.exe" <<'PY'
import sys
if "FileDescription\0".encode("utf-16-le") not in open(sys.argv[1], "rb").read():
    sys.exit("the program has no icon and version")
PY

zip="dist/frameplayerx-pc-$version-windows.zip"
rm -f "$zip"
"$python" - "$zip" dist/stage-windows <<'PY'
import os, sys, zipfile
out, root = sys.argv[1:]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    names = sorted(os.path.join(d, f) for d, _, fs in os.walk(root) for f in fs)
    for name in names:
        entry = zipfile.ZipInfo(os.path.relpath(name, root).replace(os.sep, "/"), (1980, 1, 1, 0, 0, 0))
        entry.compress_type = zipfile.ZIP_DEFLATED
        entry.external_attr = 0o644 << 16
        z.writestr(entry, open(name, "rb").read())
PY
rm -rf dist/stage-windows
echo "== $(du -h "$zip" | cut -f1) $zip"
if [ "${OS:-}" = Windows_NT ]; then
  tools/windows-setup.sh "$zip"
fi
