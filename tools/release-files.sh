#!/usr/bin/env bash
# Prints the start of a release's page: which of its files is for what.
#
# Usage: tools/release-files.sh <tag> <whether it is a beta: true|false>
set -euo pipefail
tag="$1"
beta="$2"
repo="https://github.com/${GITHUB_REPOSITORY:-remotesojourner/frameplayerx}"
files="$repo/releases/download/$tag"
guide="$repo/blob/$tag/docs/USER-GUIDE.md"

linux="[frameplayerx-pc-${tag#v}-linux.zip]($files/frameplayerx-pc-${tag#v}-linux.zip)"
if [ "$beta" = true ]; then
  # The Desktop Mode installer's file and the plain command install the latest
  # stable release.
  frame="In its Desktop Mode, open Konsole and paste \`curl -fsSL https://frameplayerx.org.uk/install.sh \\| bash -s -- --beta\`"
  option=", with \`--channel beta\`"
else
  linux="The [install command]($guide#linux-pc), or $linux"
  frame="[Install-FramePlayerX.desktop]($files/Install-FramePlayerX.desktop), in its Desktop Mode"
  option=
fi

cat <<EOF
### Which file do I need?

| To install on | Use |
|---|---|
| **A Steam Frame** | $frame |
| **A Steam Frame**, from a PC's terminal | frameplayerx-install for [Windows]($files/frameplayerx-install-windows-x86_64.exe), [Linux]($files/frameplayerx-install-linux-x86_64) or [Mac]($files/frameplayerx-install-macos-arm64)$option |
| **A Windows PC**, to stream to the headset | [FramePlayerX-PC-Setup-${tag#v}.exe]($files/FramePlayerX-PC-Setup-${tag#v}.exe) |
| **A Linux PC**, to stream to the headset | $linux |

Already have FramePlayerX? Update it under **Settings › Updates**. The [user guide]($guide#install) has the steps for each.

The zips are for those updates and for installing by hand. The one ending in \`aarch64\` is the Steam Frame's.

[Code signing policy](https://frameplayerx.org.uk/code-signing)

EOF
