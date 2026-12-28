#!/usr/bin/env bash
# Cross-compiles frameplayerx-install for Apple silicon Macs, on Linux:
# GitHub has so few Macs that a release often waited for one.
#
# Usage: tools/build-mac-installer.sh
#
# Needs zig and cargo-zigbuild (tools/requirements.txt). Rust warns that
# there is no Mac SDK; the stubs below stand in for it.
set -euo pipefail
cd "$(dirname "$0")/.."
target=aarch64-apple-darwin
out="${CARGO_TARGET_DIR:-$PWD/target}"
frameworks="$out/mac-frameworks"

# All the linker takes from a framework is the names in it, so list the ones
# checking HTTPS certificates uses. When a dependency starts to use another,
# linking fails with "undefined symbol": add it to the framework Apple
# documents it in, as from the wrong one it links but the Mac won't start it.
framework() { # name symbols...
  local name="$1"
  shift
  mkdir -p "$frameworks/$name.framework"
  cat > "$frameworks/$name.framework/$name.tbd" <<TBD
--- !tapi-tbd
tbd-version: 4
targets: [ arm64-macos ]
install-name: /System/Library/Frameworks/$name.framework/Versions/A/$name
exports:
  - targets: [ arm64-macos ]
    symbols: [ $(printf '_%s, ' "$@" | sed 's/, $//') ]
...
TBD
}
framework CoreFoundation \
  CFArrayCreate CFDataCreate CFDateCreate CFErrorCopyDescription \
  CFErrorGetCode CFRelease CFStringCreateWithBytes CFStringGetBytes \
  CFStringGetCStringPtr CFStringGetLength kCFAbsoluteTimeIntervalSince1970 \
  kCFAllocatorDefault kCFTypeArrayCallBacks
framework Security \
  SecCertificateCopySubjectSummary SecCertificateCreateWithData \
  SecCopyErrorMessageString SecPolicyCreateSSL SecTrustCreateWithCertificates \
  SecTrustEvaluateWithError SecTrustSetAnchorCertificates \
  SecTrustSetAnchorCertificatesOnly SecTrustSetOCSPResponse \
  SecTrustSetVerifyDate

# Rust's own minimum. Left to itself, zig asks for a much newer macOS.
export MACOSX_DEPLOYMENT_TARGET=11.0
export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS="-L framework=$frameworks"
rustup target add "$target"
cargo zigbuild --release --target "$target" -p frameplayerx-install

built="$out/$target/release/frameplayerx-install"
python3 - "$built" "$MACOSX_DEPLOYMENT_TARGET" <<'PY'
import struct, sys

data = open(sys.argv[1], 'rb').read()
commands, at = struct.unpack_from('<I', data, 16)[0], 32
for _ in range(commands):
    command, size = struct.unpack_from('<2I', data, at)
    if command == 0x32:  # LC_BUILD_VERSION
        needs = struct.unpack_from('<I', data, at + 12)[0]
        break
    at += size
else:
    sys.exit('no macOS version in the build')
needs = f'{needs >> 16}.{needs >> 8 & 255}'
print('needs macOS', needs)
if needs != sys.argv[2]:
    sys.exit(f'meant for macOS {sys.argv[2]}')
PY
echo "Built $built"
