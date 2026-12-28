#!/usr/bin/env bash
# Builds the PC version for Linux and writes its package into dist/:
#
#   dist/frameplayerx-pc-<version>-linux.zip
#
# Usage: tools/package-linux.sh
#
# Needs: FFmpeg's x86_64 build (tools/build-ffmpeg.sh x86_64), the depth model
# (tools/build-depth.sh x86_64), and zig and cargo-zigbuild, which link against
# glibc 2.28 as for the Frame.
set -euo pipefail
cd "$(dirname "$0")/.."
root="$PWD"
target=x86_64-unknown-linux-gnu
version="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="frameplayerx"))')"
ffmpeg="$root/third_party/ffmpeg/x86_64/lib"
[ -f "$ffmpeg/libavcodec.so" ] || { echo "missing $ffmpeg; run tools/build-ffmpeg.sh x86_64" >&2; exit 1; }
depth="$root/third_party/depth/x86_64"
[ -f "$depth/libfpdepth.so" ] || { echo "missing $depth; run tools/build-depth.sh x86_64" >&2; exit 1; }
built="${CARGO_TARGET_DIR:-target}/$target/release/frameplayerx"

# As in tools/build-frame.sh.
if [ -z "${FP_OPENSUBTITLES_API_KEY:-}" ] && [ -f opensubtitles.key ]; then
  FP_OPENSUBTITLES_API_KEY=$(<opensubtitles.key)
  export FP_OPENSUBTITLES_API_KEY
fi
# What's New: the version that first shipped each change.
FP_WHATS_NEW="$(tools/whats-new.sh "$version")"
export FP_WHATS_NEW

echo "== building FramePlayerX $version for Linux PCs"
cargo zigbuild --release --target "$target.2.28" -p frameplayerx

stage="$root/dist/stage-linux/frameplayerx"
rm -rf "$root/dist/stage-linux" && mkdir -p "$stage/lib" "$stage/licenses" "$stage/depth"
cp "$built" packaging/frameplayerx.sh LICENSE NOTICE "$stage/"
cp packaging/README-linux.txt "$stage/README.txt"
cp assets/steam/icon.png "$stage/"
cp packaging/licenses/* "$stage/licenses/"
for l in avformat.so.61 avcodec.so.61 avfilter.so.10 avutil.so.59 swresample.so.5 swscale.so.8 \
  ass.so.9 fribidi.so.0; do
  cp -L "$ffmpeg/lib$l" "$stage/lib/lib$l"
done
cp "$depth"/* "$stage/depth/"
echo "$version" > "$stage/VERSION"
cargo metadata --format-version 1 --filter-platform "$target" | python3 tools/crate-licenses.py \
  > "$stage/licenses/rust-crates.txt"

max_glibc="$(objdump -T "$stage/frameplayerx" "$stage"/lib/*.so* "$stage"/depth/*.so | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1)"
echo "highest glibc symbol version: $max_glibc"
if [ "$(printf '%s\n' "$max_glibc" GLIBC_2.28 | sort -V | tail -1)" != GLIBC_2.28 ]; then
  echo "needs newer glibc than 2.28" >&2
  exit 1
fi
# The libraries it finds are the ones beside it.
env -u LD_LIBRARY_PATH "$stage/frameplayerx" --version

zip="frameplayerx-pc-$version-linux.zip"
rm -f "dist/$zip"
(cd "$root/dist/stage-linux" && find frameplayerx -print0 | sort -z | xargs -0 touch -d "@${SOURCE_DATE_EPOCH:-0}" && zip -qrX9 "$root/dist/$zip" frameplayerx)
rm -rf "$root/dist/stage-linux"
echo "== $(du -h "dist/$zip" | cut -f1) dist/$zip"
