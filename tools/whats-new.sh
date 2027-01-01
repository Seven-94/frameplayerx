#!/usr/bin/env bash
# What's New: each change in crates/frameplayerx/whats-new/ and the version
# that first shipped it, "<name> <version>" a line, oldest first, for the
# build's FP_WHATS_NEW. That version is the earliest release tag holding
# the commit that added the change's file; a change no tag holds yet ships
# in VERSION, the one being built.
#
# Usage: tools/whats-new.sh VERSION   (needs the whole history and its tags)
set -euo pipefail
cd "$(dirname "$0")/.."
version="$1"
if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
  echo "whats-new: a shallow clone can't tell which version shipped a change" >&2
  exit 1
fi
# Git runs only three times for all of them, as starting it for each file took
# Windows half a minute.
{
  # Betas sort before their release.
  git -c versionsort.suffix=- tag --list 'v[0-9]*' --sort=v:refname \
    --format='tag %(if)%(*objectname)%(then)%(*objectname)%(else)%(objectname)%(end) %(refname:short)'
  git rev-list --parents --tags='v[0-9]*' | sed 's/^/commit /'
  git log --no-renames --diff-filter=A --name-only --format='added %H %ct' -- crates/frameplayerx/whats-new
  printf 'file %s\n' crates/frameplayerx/whats-new/*.json
} | awk -v version="$version" '
  $1 == "tag" { at[++tags] = $2; tag[tags] = substr($3, 2); next }
  $1 == "commit" { parents[$2] = $0; next }
  $1 == "added" { commit = $2; time = $3; next }
  $1 == "file" { files[++count] = $2; next }
  # Newest first, so the first time it was added stays.
  NF { by[$1] = commit; when[$1] = time }
  END {
    # Each commit goes to the first tag that reaches it.
    for (i = 1; i <= tags; i++) {
      stack[top = 1] = at[i]
      while (top) {
        c = stack[top--]
        if (c in shipped) continue
        shipped[c] = tag[i]
        n = split(parents[c], p, " ")
        for (j = 3; j <= n; j++) stack[++top] = p[j]
      }
    }
    for (i = 1; i <= count; i++) {
      f = files[i]
      name = f
      sub(/.*\//, "", name)
      sub(/\.json$/, "", name)
      # A file not committed yet comes last.
      print (f in by ? when[f] : 9999999999), name, (by[f] in shipped ? shipped[by[f]] : version)
    }
  }' | sort -n -k1,1 -k2,2 | cut -d' ' -f2-
