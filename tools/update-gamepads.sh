#!/usr/bin/env bash
# The list of gamepads and their button order, for Linux only, from
# https://github.com/mdqinc/SDL_GameControllerDB at COMMIT (the newest one if
# not given).
#
# Usage: tools/update-gamepads.sh [COMMIT]
set -euo pipefail
cd "$(dirname "$0")/.."
repo=https://github.com/mdqinc/SDL_GameControllerDB
commit="${1:-$(git ls-remote "$repo" HEAD | cut -f1)}"
raw="https://raw.githubusercontent.com/mdqinc/SDL_GameControllerDB/$commit"
# Without SDL's catch-all entry, which has a name for an id.
list="$(curl -fsSL "$raw/gamecontrollerdb.txt" | tr -d '\r' |
  grep -E '^[0-9a-f]{32},.*platform:Linux')"
{
  echo "# The Linux entries of SDL_GameControllerDB at commit ${commit:0:12}, taken by"
  echo "# tools/update-gamepads.sh: $repo"
  echo "# Licence: zlib, text in packaging/licenses/SDL_GameControllerDB-LICENSE.txt."
  echo "$list"
} > crates/frameplayerx/assets/gamecontrollerdb.txt
curl -fsSL "$raw/LICENSE" | tr -d '\r' > packaging/licenses/SDL_GameControllerDB-LICENSE.txt
echo "$(wc -l <<< "$list") gamepads"
