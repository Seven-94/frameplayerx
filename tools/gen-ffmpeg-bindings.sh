#!/usr/bin/env bash
# Regenerate crates/fp-ffmpeg-sys/src/bindings_<arch>.rs from the headers of
# our own FFmpeg build (tools/build-ffmpeg.sh). Run after changing FFmpeg.
# Needs bindgen-cli, libclang, for aarch64 the libc6-dev-arm64-cross headers,
# and for Windows MinGW-w64's (MINGW_INCLUDE says where, if not installed).
# Names of architectures as arguments generate only those.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
crate="$root/crates/fp-ffmpeg-sys"
gen() { # arch clang-target sysroot-args...
  local arch="$1" target="$2"; shift 2
  local out="$crate/src/bindings_${arch//-/_}.rs"
  bindgen "$crate/wrapper.h" -o "$out" \
    --allowlist-function '(av|avformat|avcodec|avfilter|avio|avsubtitle|swr|sws|av_bsf)_.*' \
    --allowlist-type '(AV|Swr|Sws).*' \
    --allowlist-var '(AV_|AVERROR_|AVFMT_|AVIO_|AVSEEK_|SWS_|FF_|LIBAV).*' \
    --default-enum-style consts --no-prepend-enum-name \
    --no-layout-tests --no-doc-comments --use-core \
    -- -I"$root/third_party/ffmpeg/$arch/include" --target="$target" "$@"
  echo "generated $(basename "$out") ($(wc -l < "$out") lines)"
}
archs=("$@"); [ ${#archs[@]} -eq 0 ] && archs=(x86_64 aarch64 x86_64-windows)
for arch in "${archs[@]}"; do
  case "$arch" in
    x86_64) gen x86_64 x86_64-linux-gnu ;;
    aarch64) gen aarch64 aarch64-linux-gnu --sysroot=/usr/aarch64-linux-gnu -isystem /usr/aarch64-linux-gnu/include ;;
    x86_64-windows)
      # clang doesn't look for its own headers when it targets MinGW-w64.
      clang_include="$(printf '%s\n' /usr/lib/llvm-*/lib/clang/*/include | tail -1)"
      gen x86_64-windows x86_64-w64-mingw32 -isystem "$clang_include" \
        -isystem "${MINGW_INCLUDE:-/usr/x86_64-w64-mingw32/include}" ;;
    *) echo "unknown architecture $arch" >&2; exit 1 ;;
  esac
done
