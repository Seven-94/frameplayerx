#!/usr/bin/env bash
# Build the FFmpeg libraries FramePlayerX bundles: LGPL, decode-only, no
# network protocols (all I/O goes through Rust), with dav1d for software AV1,
# zlib for compressed Matroska tracks (mkvmerge compresses PGS subtitles),
# the V4L2 memory-to-memory decoders for Qualcomm hardware decode, and one
# filter, bwdif, to deinterlace. Beside it, libass draws styled ASS
# subtitles, with FreeType and HarfBuzz built into it and FriBidi (LGPL)
# as its own library; fonts come from the app, so no fontconfig.
#
# Usage: tools/build-ffmpeg.sh [aarch64|x86_64|x86_64-windows]...
#        (default: aarch64 and x86_64)
# Output: third_party/ffmpeg/<arch>/{include,lib}
#
# aarch64 is the Frame's and x86_64 the PC version's for Linux, which the
# tests run with too. Both are compiled with zig against glibc 2.28, like
# the app; the PC's has Vulkan's hardware decoders as well.
# x86_64-windows is the PC version's for Windows, cross-compiled with
# MinGW-w64: the DLLs, and import libraries for MSVC's linker, with Vulkan's
# and Direct3D 11's hardware decoders in place of V4L2's.
#
# FP_BUILD_DIR moves the work off a slow drive (third_party/build
# otherwise), and JOBS limits how many compilers run at once.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
FFMPEG_VER=7.1.1
DAV1D_VER=1.5.3
ZLIB_VER=1.3.1
FREETYPE_VER=2.15.0
FRIBIDI_VER=1.0.18
HARFBUZZ_VER=15.2.0
LIBASS_VER=0.17.5
VULKAN_VER=1.4.304
src="$root/third_party/src"
build="${FP_BUILD_DIR:-$root/third_party/build}"
jobs="${JOBS:-$(nproc)}"
mkdir -p "$src"

# The upstream release tarballs (ffmpeg.org, VideoLAN), which Ubuntu's
# archive serves unchanged, zlib's from its GitHub releases, else zlib.net,
# FreeType's from its SourceForge releases, else Savannah's, and the
# others' GitHub releases.
# Nothing is extracted, cached or downloaded, unless it matches.
FFMPEG_SHA256=733984395e0dbbe5c046abda2dc49a5544e7e0e1e2366bba849222ae9e3a03b1
DAV1D_SHA256=732010aa5ef461fa93355ed2c6c5fedb48ddc4b74e697eaabe8907eaeb943011
ZLIB_SHA256=9a93b2b7dfdac77ceba5a558a580e74667dd6fede4585b91eefb60f03b72df23
FREETYPE_SHA256=93cd47eb719c325107f2d3cf087d06299e944c3b48a40b55537302304dea1dd5
FRIBIDI_SHA256=1de5e8073d035388b71d0b2d452b1da1f8caeea8a7702997b401fe1b6250727f
HARFBUZZ_SHA256=e2ec49090744383cdbe7df808c1cedaafba06a97be8dc4211fe546ba585f12cb
LIBASS_SHA256=2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc
VULKAN_SHA256=5e1a06b3f27e7581b55d1dea176fd97ee0a2f299406db2f437c1d2f297ceba5b

fetch() { # url dest sha256 [url...]: the first that downloads and matches
  local dest=$2 sum=$3 url
  if [ -f "$dest" ] && echo "$sum  $dest" | sha256sum -c --status; then return; fi
  rm -f "$dest"
  for url in "$1" "${@:4}"; do
    if ! curl -fsSL --retry 4 "$url" -o "$dest.part"; then
      echo "download failed: $url" >&2
    elif ! echo "$sum  $dest.part" | sha256sum -c --status; then
      echo "checksum mismatch: $url" >&2
    else
      mv -f "$dest.part" "$dest"
      return
    fi
    rm -f "$dest.part"
  done
  exit 1
}
fetch "https://archive.ubuntu.com/ubuntu/pool/universe/f/ffmpeg/ffmpeg_${FFMPEG_VER}.orig.tar.xz" "$src/ffmpeg-$FFMPEG_VER.tar.xz" "$FFMPEG_SHA256"
fetch "https://archive.ubuntu.com/ubuntu/pool/main/d/dav1d/dav1d_${DAV1D_VER}.orig.tar.xz" "$src/dav1d-$DAV1D_VER.tar.xz" "$DAV1D_SHA256"
fetch "https://github.com/madler/zlib/releases/download/v$ZLIB_VER/zlib-$ZLIB_VER.tar.gz" "$src/zlib-$ZLIB_VER.tar.gz" "$ZLIB_SHA256" \
  "https://zlib.net/fossils/zlib-$ZLIB_VER.tar.gz"
fetch "https://downloads.sourceforge.net/project/freetype/freetype2/$FREETYPE_VER/freetype-$FREETYPE_VER.tar.xz" "$src/freetype-$FREETYPE_VER.tar.xz" "$FREETYPE_SHA256" \
  "https://download.savannah.gnu.org/releases/freetype/freetype-$FREETYPE_VER.tar.xz"
fetch "https://github.com/fribidi/fribidi/releases/download/v$FRIBIDI_VER/fribidi-$FRIBIDI_VER.tar.xz" "$src/fribidi-$FRIBIDI_VER.tar.xz" "$FRIBIDI_SHA256"
fetch "https://github.com/harfbuzz/harfbuzz/releases/download/$HARFBUZZ_VER/harfbuzz-$HARFBUZZ_VER.tar.xz" "$src/harfbuzz-$HARFBUZZ_VER.tar.xz" "$HARFBUZZ_SHA256"
fetch "https://github.com/libass/libass/releases/download/$LIBASS_VER/libass-$LIBASS_VER.tar.xz" "$src/libass-$LIBASS_VER.tar.xz" "$LIBASS_SHA256"

# zig from PATH, else the pip package (tools/requirements.txt).
if command -v zig >/dev/null; then zig="$(command -v zig)"; else zig="python3 -m ziglang"; fi

zig_wrappers() { # dir arch
  mkdir -p "$1"
  # zig rejects a glibc-versioned target for preprocess-only runs (-E), used
  # by meson to read compiler defines and by FFmpeg's configure for header
  # checks. Preprocessing does not link anything, so drop the version there;
  # compiles and links target glibc 2.28 (tools/package.sh verifies).
  local tool
  for tool in cc c++; do
    cat > "$1/${tool/c++/cxx}" <<WRAP
#!/bin/sh
target=$2-linux-gnu.2.28
for a in "\$@"; do [ "\$a" = -E ] && target=$2-linux-gnu; done
exec $zig $tool -target "\$target" "\$@"
WRAP
  done
  printf '#!/bin/sh\nexec %s ar "$@"\n' "$zig" > "$1/ar"
  printf '#!/bin/sh\nexec %s ranlib "$@"\n' "$zig" > "$1/ranlib"
  printf '#!/bin/sh\nexec %s nm "$@"\n' "$zig" > "$1/nm"
  chmod +x "$1"/*
  "$1/cc" --version >/dev/null || { echo "zig does not work: install it or the tools in tools/requirements.txt" >&2; exit 1; }
}

# Puts the DLLs in lib/, each with an import library MSVC's linker takes.
import_libraries() { # out work
  local out="$1" work="$2" dll name
  mv "$out"/bin/*.dll "$out/lib/"
  rm -rf "${out:?}/bin" "$out"/lib/*.a "$out"/lib/*.lib
  for dll in "$out"/lib/*.dll; do
    name="$(basename "$dll" .dll)"
    { echo "LIBRARY $name.dll"; echo EXPORTS
      x86_64-w64-mingw32-objdump -p "$dll" |
        awk '/^\[Ordinal\/Name Pointer\] Table/ {t=1; next} t && /\[ *[0-9]+\]/ {print "  " $NF} t && !NF {t=0}'
    } > "$work/$name.def"
    [ "$(wc -l < "$work/$name.def")" -gt 2 ] || { echo "$name.dll exports nothing" >&2; exit 1; }
    # avcodec-61 is linked as avcodec, libass-9 as ass.
    name="${name%-*}"
    $zig dlltool -m i386:x86-64 -d "$work/$(basename "$dll" .dll).def" -l "$out/lib/${name#lib}.lib"
  done
}

build_arch() {
  local arch="$1" out="$root/third_party/ffmpeg/$1" work="$build/$1"
  rm -rf "$work"; mkdir -p "$work" "$out"
  tar -xf "$src/dav1d-$DAV1D_VER.tar.xz" -C "$work"
  tar -xf "$src/ffmpeg-$FFMPEG_VER.tar.xz" -C "$work"
  tar -xf "$src/zlib-$ZLIB_VER.tar.gz" -C "$work"
  local lib
  for lib in "freetype-$FREETYPE_VER" "fribidi-$FRIBIDI_VER" "harfbuzz-$HARFBUZZ_VER" "libass-$LIBASS_VER"; do
    tar -xf "$src/$lib.tar.xz" -C "$work"
  done
  local dav1d_dir; dav1d_dir="$(ls -d "$work"/dav1d-*/)"
  local ff_dir; ff_dir="$(ls -d "$work"/ffmpeg-*/)"
  local zlib_dir; zlib_dir="$(ls -d "$work"/zlib-*/)"

  local cc=cc ar=ar ranlib=ranlib cross_args=() meson_cross=()
  local windows=; [ "$arch" = x86_64-windows ] && windows=1
  # The PC version decodes with Vulkan.
  local vulkan=()
  if [ "$arch" != aarch64 ]; then
    fetch "https://github.com/KhronosGroup/Vulkan-Headers/archive/refs/tags/v$VULKAN_VER.tar.gz" "$src/vulkan-headers-$VULKAN_VER.tar.gz" "$VULKAN_SHA256"
    tar -xf "$src/vulkan-headers-$VULKAN_VER.tar.gz" -C "$work"
    patch -s -p1 -d "$ff_dir" <"$root/tools/ffmpeg-vulkan.patch"
    # shellcheck disable=SC2054 # the commas are FFmpeg's
    vulkan=(--enable-vulkan "--extra-cflags=-I$work/Vulkan-Headers-$VULKAN_VER/include"
            --enable-hwaccel=h264_vulkan,hevc_vulkan,av1_vulkan)
  fi
  # What only one system has: its hardware decoders, and how its libraries
  # find each other.
  # shellcheck disable=SC2016 # $ORIGIN is literal: FriBidi is found beside it
  local ass_link='-Wl,-rpath,$ORIGIN'
  # shellcheck disable=SC2054 # the commas are FFmpeg's
  local system_args=(
    --enable-v4l2-m2m
    --enable-decoder=h264_v4l2m2m,hevc_v4l2m2m,vp8_v4l2m2m,vp9_v4l2m2m,mpeg4_v4l2m2m
    --extra-ldflags="-Wl,-rpath,\\\$\$ORIGIN")
  if [ -z "$windows" ]; then
    zig_wrappers "$work/zig" "$arch"
    cc="$work/zig/cc"; ar="$work/zig/ar"; ranlib="$work/zig/ranlib"
    cat > "$work/cross.ini" <<INI
[binaries]
c = '$work/zig/cc'
cpp = '$work/zig/cxx'
ar = '$work/zig/ar'
strip = 'true'
pkg-config = 'pkg-config'
[host_machine]
system = 'linux'
cpu_family = '$arch'
cpu = '$arch'
endian = 'little'
INI
    meson_cross=(--cross-file "$work/cross.ini")
    cross_args=(--enable-cross-compile --arch="$arch" --target-os=linux
                --cc="$cc" --cxx="$work/zig/cxx" --ar="$ar" --ranlib="$ranlib"
                --nm="$work/zig/nm" --strip=true --host-cc=cc)
  else
    local mingw=x86_64-w64-mingw32
    command -v "$mingw-gcc" >/dev/null || { echo "$mingw-gcc not found: install mingw-w64" >&2; exit 1; }
    cc="$mingw-gcc"; ar="$mingw-ar"; ranlib="$mingw-ranlib"
    cat > "$work/cross.ini" <<INI
[binaries]
c = '$mingw-gcc'
cpp = '$mingw-g++'
ar = '$mingw-ar'
strip = '$mingw-strip'
windres = '$mingw-windres'
pkg-config = 'pkg-config'
[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
INI
    meson_cross=(--cross-file "$work/cross.ini")
    cross_args=(--enable-cross-compile --arch=x86_64 --target-os=mingw32
                --cross-prefix="$mingw-" --host-cc=cc)
    ass_link='-static-libgcc'
    # The code the d3d11va2 ones share is only built with the older ones.
    # shellcheck disable=SC2054 # the commas are FFmpeg's
    system_args=(
      --enable-d3d11va
      --enable-hwaccel=h264_d3d11va,hevc_d3d11va,av1_d3d11va,vp9_d3d11va,mpeg2_d3d11va,vc1_d3d11va
      --enable-hwaccel=h264_d3d11va2,hevc_d3d11va2,av1_d3d11va2,vp9_d3d11va2,mpeg2_d3d11va2,vc1_d3d11va2
      --extra-ldflags=-static-libgcc)
  fi

  echo "== dav1d ($arch)"
  local x86asm=()
  [ "$arch" != aarch64 ] && ! command -v nasm >/dev/null && x86asm=(-Denable_asm=false)
  meson setup "$work/dav1d-build" "$dav1d_dir" "${meson_cross[@]}" \
    --prefix="$work/dav1d-prefix" --libdir=lib --buildtype=release \
    --default-library=static -Db_staticpic=true \
    -Denable_tools=false -Denable_tests=false -Denable_examples=false "${x86asm[@]}" \
    >"$work/dav1d-setup.log" 2>&1 || { tail -40 "$work/dav1d-setup.log"; tail -40 "$work/dav1d-build/meson-logs/meson-log.txt" 2>/dev/null; exit 1; }
  ninja -j"$jobs" -C "$work/dav1d-build" install >"$work/dav1d-build.log" 2>&1 || { tail -40 "$work/dav1d-build.log"; exit 1; }

  echo "== zlib ($arch)"
  (cd "$zlib_dir" && CC="$cc" AR="$ar" RANLIB="$ranlib" CFLAGS="-O2 -fPIC" \
    ./configure --static --prefix="$work/zlib-prefix" >"$work/zlib-configure.log" 2>&1 &&
    make -j"$jobs" install >"$work/zlib-build.log" 2>&1) ||
    { tail -40 "$work/zlib-configure.log" "$work/zlib-build.log"; exit 1; }

  echo "== libass ($arch)"
  local ass="$work/ass-prefix"
  # Without debug information, which zig adds and which would make libass
  # ten times its size; the symbols stay for crash reports.
  meson_lib() { # name kind(static|shared) [meson options...]
    local name="$1" kind="$2"; shift 2
    local dir; dir="$(ls -d "$work/$name"-*/)"
    meson setup "$work/$name-build" "$dir" "${meson_cross[@]}" \
      --prefix="$ass" --libdir=lib --buildtype=release \
      --default-library="$kind" -Db_staticpic=true \
      --pkg-config-path="$ass/lib/pkgconfig" --wrap-mode=nofallback "$@" \
      >"$work/$name-setup.log" 2>&1 || { tail -40 "$work/$name-setup.log"; tail -40 "$work/$name-build/meson-logs/meson-log.txt" 2>/dev/null; exit 1; }
    ninja -j"$jobs" -C "$work/$name-build" install >"$work/$name-build.log" 2>&1 || { tail -40 "$work/$name-build.log"; exit 1; }
  }
  meson_lib freetype static -Dc_args=-g0 -Dbrotli=disabled -Dbzip2=disabled \
    -Dharfbuzz=disabled -Dpng=disabled -Dzlib=disabled -Dtests=disabled
  meson_lib fribidi shared -Dc_args=-g0 -Ddocs=false -Dbin=false -Dtests=false \
    -Ddeprecated=false
  meson_lib harfbuzz static -Dc_args=-g0 -Dcpp_args=-g0 -Dglib=disabled -Dgobject=disabled \
    -Dcairo=disabled -Dchafa=disabled -Dpng=disabled -Dzlib=disabled -Dicu=disabled \
    -Dfreetype=disabled -Draster=disabled -Dvector=disabled -Dgpu=disabled \
    -Dsubset=disabled -Dtests=disabled -Dintrospection=disabled -Ddocs=disabled \
    -Dutilities=disabled
  local ass_asm=()
  [ "$arch" != aarch64 ] && ! command -v nasm >/dev/null && ass_asm=(-Dasm=disabled)
  meson_lib libass shared -Dc_args=-g0 -Dfontconfig=disabled -Ddirectwrite=disabled -Dcoretext=disabled \
    -Dlibunibreak=disabled -Drequire-system-font-provider=false -Dtest=disabled \
    -Dcompare=disabled -Dprofile=disabled -Dfuzz=disabled -Dcheckasm=disabled \
    "${ass_asm[@]}" -Dc_link_args="$ass_link"
  mkdir -p "$out/lib"
  if [ -n "$windows" ]; then
    cp "$ass"/bin/libass-*.dll "$ass"/bin/libfribidi-*.dll "$out/lib/"
  else
    cp -a "$ass"/lib/libass.so* "$ass"/lib/libfribidi.so* "$out/lib/"
  fi
  mkdir -p "$out/include/ass"
  cp "$ass"/include/ass/*.h "$out/include/ass/"

  echo "== ffmpeg ($arch)"
  # mpegps tells what an MPG's video is by trying the raw demuxers on it;
  # without mpegvideo it takes it for MP3.
  local asm=()
  [ "$arch" != aarch64 ] && ! command -v nasm >/dev/null && asm=(--disable-x86asm)
  (cd "$ff_dir" && PKG_CONFIG_LIBDIR="$work/dav1d-prefix/lib/pkgconfig:$work/zlib-prefix/lib/pkgconfig" ./configure \
    --prefix="$out" "${cross_args[@]}" "${asm[@]}" \
    --pkg-config=pkg-config --pkg-config-flags=--static \
    --enable-shared --disable-static --enable-pic \
    --disable-programs --disable-doc --disable-debug \
    --disable-autodetect --disable-network --disable-avdevice --disable-postproc \
    --disable-everything \
    --enable-libdav1d --enable-zlib "${system_args[@]}" "${vulkan[@]}" \
    --enable-swscale --enable-swresample \
    --enable-avfilter --enable-filter=buffer,buffersink,bwdif \
    --enable-protocol=file \
    --enable-demuxer=mov,matroska,mpegts,mpegps,mpegvideo,avi,asf,flv,ogg,mp3,aac,wav,flac,srt,ass,webvtt,sup,hls,image2,mjpeg \
    --enable-decoder=h264,hevc,vp8,vp9,av1,libdav1d,mpeg4,mpeg2video,mpeg1video,vc1,wmv3,wmv2,wmv1,prores,mjpeg,png \
    --enable-decoder=aac,aac_latm,ac3,eac3,mp3,mp3float,mp2,opus,vorbis,flac,alac,dca,truehd \
    --enable-decoder=wmav1,wmav2,wmapro,wmalossless,wmavoice \
    --enable-decoder=pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_s16be,pcm_s24be,pcm_bluray,pcm_dvd \
    --enable-decoder=srt,subrip,ass,ssa,webvtt,movtext,pgssub,dvdsub,dvbsub \
    --enable-parser=h264,hevc,vp8,vp9,av1,aac,aac_latm,ac3,mpegaudio,opus,vorbis,flac,mpeg4video,mpegvideo,vc1,dca,mlp,mjpeg,png \
    --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,vp9_superframe_split,extract_extradata,null \
    > "$work/configure.log" 2>&1) || { tail -30 "$work/configure.log"; tail -40 "$ff_dir/ffbuild/config.log"; exit 1; }
  # configure only warns about a component name it doesn't know (the
  # mov_text decoder is "movtext"), which would leave it out unseen.
  if grep -q "did not match anything" "$work/configure.log"; then
    grep "did not match anything" "$work/configure.log" >&2; exit 1
  fi
  # zig's glibc headers have no <sys/sysctl.h> (removed from glibc 2.32), but
  # configure's link test still finds the symbol; FFmpeg never needs it on Linux.
  sed -i 's/^#define HAVE_SYSCTL 1$/#define HAVE_SYSCTL 0/' "$ff_dir/config.h"
  grep -q '^#define CONFIG_ZLIB 1$' "$ff_dir/config.h" || { echo "FFmpeg configured without zlib" >&2; exit 1; }
  grep -q '^#define CONFIG_BWDIF_FILTER 1$' "$ff_dir/config_components.h" || { echo "FFmpeg configured without bwdif" >&2; exit 1; }
  make -C "$ff_dir" -j"$jobs" >"$work/make.log" 2>&1 || { tail -40 "$work/make.log"; exit 1; }
  make -C "$ff_dir" install >/dev/null
  [ -z "$windows" ] || import_libraries "$out" "$work"
  rm -rf "$out/share" "$out/lib/pkgconfig"
  grep -E "^(libdav1d|v4l2_m2m|hevc_v4l2m2m_decoder)" "$ff_dir/ffbuild/config.mak" | head -5 || true

  ls -la "$out/lib"
}

archs=("$@"); [ ${#archs[@]} -eq 0 ] && archs=(x86_64 aarch64)
for a in "${archs[@]}"; do build_arch "$a"; done
echo "FFmpeg $FFMPEG_VER and libass $LIBASS_VER ready in third_party/ffmpeg/"
