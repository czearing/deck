#!/bin/bash
# Packs the build for one system and adds it to this push's release: package.sh windows deck.exe
set -euo pipefail
os=$1 exe=$2
tag=v0.1.$DECK_BUILD
target/release/$exe version
gh release download data -p known.db
if [ "$os" = macos ]; then
  bash tools/macos.sh known.db
  ditto -c -k --norsrc --keepParent target/release/Deck.app Deck-macos.zip
fi
python - "$os" "$exe" <<'E'
import hashlib, json, os, sys, zipfile
system, exe = sys.argv[1:]
build, repo = int(os.environ["DECK_BUILD"]), os.environ["GH_REPO"]

def pack(name, *files):
    with zipfile.ZipFile(f"{name}-{system}.zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for f in files:
            z.write(f, os.path.basename(f))

def asset(name):
    path = f"{name}-{system}.zip"
    with open(path, "rb") as f:
        return {
            "url": f"https://github.com/{repo}/releases/download/v0.1.{build}/{path}",
            "sha256": hashlib.sha256(f.read()).hexdigest(),
        }

# Standalone installs only replace the binary. Finder apps need the whole signed bundle.
pack("update", f"target/release/{exe}")
latest = {"build": build, **asset("update")}
if system == "macos":
    latest["app"] = asset("Deck")
else:
    pack("Deck", f"target/release/{exe}", "known.db")
with open(f"latest-{system}.json", "w") as f:
    json.dump(latest, f)
E
files="Deck-$os.zip update-$os.zip latest-$os.json"
if ! gh release upload $tag $files --clobber 2>/dev/null; then
  # GitHub sometimes has no Mac to build on. The last Mac build stands in until this push's own replaces it.
  if [ "$os" = windows ]; then
    for f in Deck-macos.zip update-macos.zip latest-macos.json; do
      gh release download -p $f && files="$files $f" || true
    done
  fi
  gh release create $tag $files --target $GITHUB_SHA --title "Deck 0.1.$DECK_BUILD" --notes "$(git log -1 --format=%s)" --latest
fi
