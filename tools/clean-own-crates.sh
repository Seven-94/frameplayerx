#!/usr/bin/env bash
# Removes our own crates' builds from target/ and leaves the libraries', for
# CI's caches: a fresh checkout builds ours again anyway, and they take most
# of the room.
#
# Usage: tools/clean-own-crates.sh [--release] [--target <triple>]
set -euo pipefail
cd "$(dirname "$0")/.."
packages=()
for crate in crates/*/; do
  packages+=(-p "$(basename "$crate")")
done
cargo clean "$@" "${packages[@]}"
