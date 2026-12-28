#!/usr/bin/env bash
# Makes the PC version's setup program for Windows from its zip:
#
#   dist/FramePlayerX-PC-Setup-<version>.exe
#
# Usage, on Windows in Git Bash: tools/windows-setup.sh <zip>
#
# <zip> is what tools/package-windows.sh made. Needs Python 3 and Inno Setup
# 6.7 (ISCC says where its compiler is, if not in Program Files).
set -euo pipefail
zip="$(realpath "$1")"
cd "$(dirname "$0")/.."
iscc="${ISCC:-/c/Program Files (x86)/Inno Setup 6/ISCC.exe}"
[ -f "$iscc" ] || { echo "missing $iscc; install Inno Setup 6.7 (https://jrsoftware.org/isinfo.php)" >&2; exit 1; }

rm -rf dist/stage-windows && mkdir -p dist/stage-windows
python -m zipfile -e "$zip" dist/stage-windows
stage=dist/stage-windows/frameplayerx
version="$(tr -d '\r\n' < "$stage/VERSION")"
# It starts, with the FFmpeg beside it.
PATH="$PWD/$stage:$PATH" "$stage/frameplayerx.exe" --version

setup="dist/FramePlayerX-PC-Setup-$version.exe"
rm -f "$setup"
# Git Bash would take the options for paths. Windows wants plain numbers for
# the version in the file's properties.
MSYS2_ARG_CONV_EXCL='*' "$iscc" /Qp "/DStage=$(cygpath -aw "$stage")" "/DVersion=${version%%-*}" \
  "/O$(cygpath -aw dist)" "/F$(basename "$setup" .exe)" "$(cygpath -w packaging/windows/setup.iss)"
rm -rf dist/stage-windows
echo "== $(du -h "$setup" | cut -f1) $setup"
