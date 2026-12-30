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
# Git Bash would take the options for paths. Windows wants one of the versions in
# the file's properties as plain numbers.
MSYS2_ARG_CONV_EXCL='*' "$iscc" /Qp "/DStage=$(cygpath -aw "$stage")" "/DVersion=$version" "/DNumbers=${version%%-*}" \
  "/O$(cygpath -aw dist)" "/F$(basename "$setup" .exe)" "$(cygpath -w packaging/windows/setup.iss)"
# Inno Setup fills these out with spaces, and SignPath signs only a file with
# exactly our name and version.
python - "$setup" <<'PY'
import struct, sys
with open(sys.argv[1], "r+b") as f:
    data = f.read()
    for name in ("ProductName", "ProductVersion"):
        key = f"{name}\0".encode("utf-16-le")
        entry = data.index(key) - 6
        value = entry + (6 + len(key) + 3 & ~3)
        size = 2 * struct.unpack_from("<H", data, entry + 2)[0]
        text = data[value:value + size].decode("utf-16-le").rstrip(" \0") + "\0"
        f.seek(entry + 2)
        f.write(struct.pack("<H", len(text)))
        f.seek(value)
        f.write(text.encode("utf-16-le").ljust(size, b"\0"))
PY
rm -rf dist/stage-windows
echo "== $(du -h "$setup" | cut -f1) $setup"
