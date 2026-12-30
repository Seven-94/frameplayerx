#!/usr/bin/env bash
# Builds what Show in 3D works out a 2D video's depth with: ZipDepth's model,
# converted for ncnn, and libfpdepth.so (fpdepth.dll), which runs it.
#
# Usage: tools/build-depth.sh [--library] [aarch64|x86_64|x86_64-windows]...
#        (default: all three)
# Output: third_party/depth/<arch>/
#
# --library builds only the library and leaves the model there as it is, for
# releases, which sign a fpdepth.dll of their own. FP_VERSION is the version in
# its properties.
#
# aarch64 is the Frame's, and the other two the PC version's; those for Linux
# are against glibc 2.28, like the app. All are cross-compiled with zig. The
# player looks for them in depth/ beside its binary, on Windows right beside
# it, or in FRAMEPLAYERX_DEPTH_DIR.
#
# Needs cmake, ninja, git, python3 with venv, and zig as tools/build-ffmpeg.sh
# does. FP_BUILD_DIR moves the work off a slow drive, and JOBS limits how many
# compilers run at once.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
here="$root/tools/depth3d"
work="${FP_BUILD_DIR:-$root/third_party/build}/depth"
NCNN=404c75f8d12363ec33efeea32c78664f69bbf09d
ZIPDEPTH=91f3fd21e131641f51e8d35736d1958350180e3a
# As WIDTH and HEIGHT in crates/fp-render/src/depth_map.rs.
SIZE=512x288
model=true
if [ "${1:-}" = --library ]; then
  model=false
  shift
fi
archs=("$@")
[ $# -gt 0 ] || archs=(aarch64 x86_64 x86_64-windows)

mkdir -p "$work"
fetch() { # dir url commit
  [ "$(git -C "$work/$1" rev-parse -q --verify HEAD 2>/dev/null)" = "$3" ] && return
  rm -rf "${work:?}/$1"
  git init -q "$work/$1"
  git -C "$work/$1" fetch -q --depth 1 "$2" "$3"
  git -C "$work/$1" checkout -q FETCH_HEAD
}
if [ "$model" = true ]; then fetch ZipDepth https://github.com/fabiotosi92/ZipDepth "$ZIPDEPTH"; fi
fetch ncnn https://github.com/Tencent/ncnn "$NCNN"

if command -v zig >/dev/null; then zig="$(command -v zig)"; else zig="python3 -m ziglang"; fi
zig_wrappers() { # dir target
  mkdir -p "$1"
  local tool
  for tool in cc c++; do
    printf '#!/bin/sh\nexec %s %s -target %s "$@"\n' "$zig" "$tool" "$2" > "$1/$tool"
  done
  for tool in ar ranlib rc; do
    printf '#!/bin/sh\nexec %s %s "$@"\n' "$zig" "$tool" > "$1/$tool"
  done
  chmod +x "$1"/*
}

# SignPath signs nothing without our name and the release's version
# (packaging/signpath/programs.xml).
properties() { # file
  local version="${FP_VERSION:-0.0.0-dev}"
  local numbers="${version%%-*}"
  cat > "$1" <<EOF
1 VERSIONINFO
FILEVERSION ${numbers//./,},0
PRODUCTVERSION ${numbers//./,},0
FILEOS 0x40004L
FILETYPE 2
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "FramePlayerX depth model"
      VALUE "FileVersion", "$version"
      VALUE "ProductName", "FramePlayerX"
      VALUE "ProductVersion", "$version"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
EOF
}

convert() {
  [ -f "$work/models/zipdepth_$SIZE.ncnn.bin" ] && return
  python3 -m venv "$work/venv"
  "$work/venv/bin/pip" install -q torch==2.11.0 torchvision==0.26.0 --index-url https://download.pytorch.org/whl/cpu
  "$work/venv/bin/pip" install -q ncnn==1.0.20261020 pnnx==20261020 numpy opencv-python-headless
  "$work/venv/bin/python" "$here/convert.py" "$work" "$SIZE"
}

build_arch() {
  local arch="$1" out="$root/third_party/depth/$1" lib="$work/ncnn-$1" bin="$work/zig-$1"
  # zig has no OpenMP library, so ncnn's own small one takes its place;
  # without any, the model runs on one thread whatever it is asked for. And
  # zig's debug info, on by default, would put the build folder's paths in.
  local flags=-g0 system=Linux name=libfpdepth.so link=("-Wl,-soname,libfpdepth.so")
  if [ "$arch" = x86_64-windows ]; then
    # Of its threads, ncnn's OpenMP takes one part from pthreads.
    flags="-g0 -include pthread.h" system=Windows name=fpdepth.dll link=()
    zig_wrappers "$bin" x86_64-windows-gnu
  else
    zig_wrappers "$bin" "$arch-linux-gnu.2.28"
  fi
  # A PC's has its layers once more for each of these, which treble the
  # library: most are nothing to this model, and AVX2 is quick enough for it.
  local args=()
  if [ "$arch" != aarch64 ]; then
    local kind
    for kind in AVX512 AVXVNNI AVXNECONVERT FMA4 XOP INT8 BF16; do args+=("-DNCNN_$kind=OFF"); done
  fi
  cmake -S "$work/ncnn" -B "$lib" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_SYSTEM_NAME="$system" -DCMAKE_SYSTEM_PROCESSOR="${arch%-windows}" \
    -DCMAKE_C_COMPILER="$bin/cc" -DCMAKE_CXX_COMPILER="$bin/c++" -DCMAKE_RC_COMPILER="$bin/rc" \
    -DCMAKE_AR="$bin/ar" -DCMAKE_RANLIB="$bin/ranlib" -DCMAKE_CXX_FLAGS="$flags" \
    -DCMAKE_INSTALL_PREFIX="$lib/install" -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DNCNN_OPENMP=ON -DNCNN_SIMPLEOMP=ON -DNCNN_VULKAN=OFF -DNCNN_BUILD_TOOLS=OFF \
    -DNCNN_BUILD_EXAMPLES=OFF -DNCNN_BUILD_BENCHMARK=OFF -DNCNN_BUILD_TESTS=OFF "${args[@]}" > "$lib.log" 2>&1 ||
    { tail -40 "$lib.log" >&2; exit 1; }
  cmake --build "$lib" ${JOBS:+-j "$JOBS"} >> "$lib.log" 2>&1 || { tail -40 "$lib.log" >&2; exit 1; }
  cmake --install "$lib" >> "$lib.log"
  if [ "$system" = Windows ]; then
    properties "$lib/fpdepth.rc"
    "$bin/rc" /fo "$lib/fpdepth.res" "$lib/fpdepth.rc" >> "$lib.log" 2>&1 || { tail -40 "$lib.log" >&2; exit 1; }
    link=("$lib/fpdepth.res")
  fi
  "$bin/c++" -std=c++17 -O2 -g0 -s -fPIC -shared -fvisibility=hidden -fvisibility-inlines-hidden \
    -I"$here" -I"$lib/install/include/ncnn" "$here/fpdepth.cpp" -o "$lib/$name" "${link[@]}" \
    "$lib/install/lib/libncnn.a" -lpthread -lm >> "$lib.log" 2>&1 || { tail -40 "$lib.log" >&2; exit 1; }
  mkdir -p "$out"
  cp "$lib/$name" "$out/"
  if [ "$model" = true ]; then cp "$work/models/zipdepth_$SIZE".ncnn.{param,bin} "$out/"; fi
  ls -l "$out"
}

for arch in "${archs[@]}"; do
  case "$arch" in
    aarch64 | x86_64 | x86_64-windows) ;;
    *) echo "unknown architecture $arch" >&2; exit 2 ;;
  esac
done
if [ "$model" = true ]; then convert; fi
for arch in "${archs[@]}"; do build_arch "$arch"; done
