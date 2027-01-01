#!/usr/bin/env python3
"""Takes the player out of the PC version's Windows zip to be signed, and puts
our signed programs in.

Usage: tools/windows-programs.py take|put <zip> <folder>

The rest of the zip, such as FFmpeg's DLLs, stays as it is.
"""

import os
import sys
import zipfile


def take(archive, folder):
    os.makedirs(folder, exist_ok=True)
    with zipfile.ZipFile(archive) as z, open(os.path.join(folder, "frameplayerx.exe"), "wb") as f:
        f.write(z.read("frameplayerx/frameplayerx.exe"))


def put(archive, folder):
    new = {}
    for name in ("frameplayerx.exe", "fpdepth.dll"):
        with open(os.path.join(folder, name), "rb") as f:
            new[f"frameplayerx/{name}"] = f.read()
    with zipfile.ZipFile(archive) as old, zipfile.ZipFile(archive + ".new", "w") as z:
        if missing := new.keys() - set(old.namelist()):
            sys.exit(f"{archive} has no {', '.join(sorted(missing))}")
        for entry in old.infolist():
            z.writestr(entry, new.get(entry.filename) or old.read(entry), compresslevel=9)
    os.replace(archive + ".new", archive)


if __name__ == "__main__":
    commands = {"take": take, "put": put}
    if len(sys.argv) != 4 or sys.argv[1] not in commands:
        sys.exit(__doc__)
    commands[sys.argv[1]](sys.argv[2], sys.argv[3])
