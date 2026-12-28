#!/usr/bin/env bash
# Compiles cargo-xwin, with which Linux builds the PC version for Windows, into
# third_party/cargo-xwin/.
#
# Usage: tools/build-cargo-xwin.sh
#
# The published program (tools/requirements.txt) does the same, but is linked
# with musl, whose memory allocator is slow: on four cores it takes over 4
# minutes to unpack Microsoft's libraries, and this one half a minute.
set -euo pipefail
cd "$(dirname "$0")/.."
version="$(sed -n 's/^cargo-xwin==\([0-9.]*\).*/\1/p' tools/requirements.txt)"
out="$PWD/third_party/cargo-xwin"
rm -rf "$out"
rustup toolchain install
cargo install cargo-xwin --version "$version" --locked --root "$out"
cp "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/"cargo-xwin-$version/LICENSE" "$out/"
