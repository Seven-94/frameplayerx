#!/usr/bin/env bash
# Builds the PC version and writes its packages into dist/:
#
#   dist/FramePlayerX-PC-Setup-<version>.exe    the setup program
#   dist/frameplayerx-pc-<version>-windows.zip  the same without one, which
#                                               in-app updates use
#
# Usage, on Windows in Git Bash: tools/package-windows.sh
#
# Needs: Rust with Visual Studio's C++ build tools, Python 3, Inno Setup 6.7
# (ISCC says where its compiler is, if not in Program Files), and FFmpeg's
# DLLs and the depth model, which are cross-compiled on Linux or in WSL
# (tools/build-ffmpeg.sh x86_64-windows, tools/build-depth.sh x86_64-windows).
set -euo pipefail
cd "$(dirname "$0")/.."
target=x86_64-pc-windows-msvc
version="$(cargo metadata --no-deps --format-version 1 | python -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="frameplayerx"))' | tr -d '\r')"
ffmpeg=third_party/ffmpeg/x86_64-windows/lib
[ -f "$ffmpeg/avcodec-61.dll" ] || { echo "missing $ffmpeg; run tools/build-ffmpeg.sh x86_64-windows" >&2; exit 1; }
depth=third_party/depth/x86_64-windows
[ -f "$depth/fpdepth.dll" ] || { echo "missing $depth; run tools/build-depth.sh x86_64-windows" >&2; exit 1; }
iscc="${ISCC:-/c/Program Files (x86)/Inno Setup 6/ISCC.exe}"
[ -f "$iscc" ] || { echo "missing $iscc; install Inno Setup 6.7 (https://jrsoftware.org/isinfo.php)" >&2; exit 1; }

# As in tools/build-frame.sh.
if [ -z "${FP_OPENSUBTITLES_API_KEY:-}" ] && [ -f opensubtitles.key ]; then
  FP_OPENSUBTITLES_API_KEY=$(<opensubtitles.key)
  export FP_OPENSUBTITLES_API_KEY
fi
# What's New: the version that first shipped each change.
FP_WHATS_NEW="$(tools/whats-new.sh "$version")"
export FP_WHATS_NEW

echo "== building FramePlayerX $version for Windows"
# The app's own crate on all cores, which takes a third off its time. What
# must be fast is in the other crates.
cargo build --release --target "$target" -p frameplayerx \
  --config 'profile.release.package.frameplayerx.codegen-units=16'

stage=dist/stage-windows/frameplayerx
rm -rf dist/stage-windows && mkdir -p "$stage/licenses"
cp "target/$target/release/frameplayerx.exe" "$ffmpeg"/*.dll "$depth"/* "$stage/"
cp packaging/README-windows.txt "$stage/README.txt"
cp LICENSE NOTICE "$stage/"
cp packaging/licenses/* "$stage/licenses/"
printf '%s\n' "$version" > "$stage/VERSION"
cargo metadata --format-version 1 --filter-platform "$target" | python tools/crate-licenses.py \
  > "$stage/licenses/rust-crates.txt"

# A PC may not have Visual C++'s runtime: nothing may ask for it.
if grep -qi 'vcruntime140\|msvcp140' "$stage"/*.exe "$stage"/*.dll; then
  echo "needs the Visual C++ runtime" >&2
  exit 1
fi
# The FFmpeg it links is the one beside it.
PATH="$PWD/$stage:$PATH" "$stage/frameplayerx.exe" --version

zip="dist/frameplayerx-pc-$version-windows.zip"
rm -f "$zip"
python - "$zip" dist/stage-windows <<'PY'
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

setup="dist/FramePlayerX-PC-Setup-$version.exe"
rm -f "$setup"
# Git Bash would take the options for paths. Windows wants plain numbers for
# the version in the file's properties.
MSYS2_ARG_CONV_EXCL='*' "$iscc" /Qp "/DStage=$(cygpath -aw "$stage")" "/DVersion=${version%%-*}" \
  "/O$(cygpath -aw dist)" "/F$(basename "$setup" .exe)" "$(cygpath -w packaging/windows/setup.iss)"
rm -rf dist/stage-windows
echo "== $(du -h "$zip" | cut -f1) $zip"
echo "== $(du -h "$setup" | cut -f1) $setup"
