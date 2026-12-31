#!/bin/bash
# Puts the cores Deck is pinned to into the release, each under its own hash so none ever changes: pin.sh macos|windows [built]
# Everything in the folder of built ones is added too. The rest are libretro's, which only keeps the newest, so a new pin has to
# be committed the day it's made.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
if [ "$1" = windows ]; then
  ext=dll from=windows/x86_64 column=2
else
  ext=dylib from=apple/osx/arm64 column=3
fi
have=$(gh release view cores --json assets --jq '.assets[].name')
tmp=$(mktemp -d)

add() { # the zip of a core, and the hash it must have if that's known
  file=$(basename "$1" .zip)
  sum=$(unzip -p "$1" "$file" | shasum -a 256 | cut -d' ' -f1)
  if [ -n "${2:-}" ] && [ "$sum" != "$2" ]; then
    echo "$file is $sum now, not $2"
    return 1
  fi
  echo "$file $sum"
  name=$file-${sum:0:12}.zip
  if grep -qx "$name" <<<"$have"; then return; fi
  cp "$1" "$tmp/$name"
  gh release upload cores "$tmp/$name"
}

if [ -n "${2:-}" ]; then
  for zip in "$2"/*.zip; do add "$zip"; done
  have=$(gh release view cores --json assets --jq '.assets[].name')
fi
bad=0
while read -r core win mac; do
  sum=$([ "$column" = 2 ] && echo "$win" || echo "$mac")
  file=${core}_libretro.$ext
  if grep -qx "$file-${sum:0:12}.zip" <<<"$have"; then continue; fi
  curl -fsSL --retry 3 -o "$tmp/$file.zip" "https://buildbot.libretro.com/nightly/$from/latest/$file.zip"
  add "$tmp/$file.zip" "$sum" || bad=1
done < <(grep -v '^#' "$here/pinned.txt")
exit $bad
