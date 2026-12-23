#!/bin/bash
# Packs the build for one system and adds it to this push's release: package.sh windows deck.exe
set -euo pipefail
os=$1 exe=$2
tag=v0.1.$DECK_BUILD
target/release/$exe version
gh release download data -p known.db
python - "$os" "$exe" <<'E'
import hashlib, json, os, sys, zipfile
system, exe = sys.argv[1:]
# The update is the program alone; the first install also brings the release database.
for name, files in [("update", [f"target/release/{exe}"]), ("Deck", [f"target/release/{exe}", "known.db"])]:
    with zipfile.ZipFile(f"{name}-{system}.zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for f in files:
            z.write(f, os.path.basename(f))
build, repo = int(os.environ["DECK_BUILD"]), os.environ["GH_REPO"]
json.dump({
    "build": build,
    "url": f"https://github.com/{repo}/releases/download/v0.1.{build}/update-{system}.zip",
    "sha256": hashlib.sha256(open(f"update-{system}.zip", "rb").read()).hexdigest(),
}, open(f"latest-{system}.json", "w"))
E
files="Deck-$os.zip update-$os.zip latest-$os.json"
gh release upload $tag $files 2>/dev/null ||
  gh release create $tag $files --target $GITHUB_SHA --title "Deck 0.1.$DECK_BUILD" --notes "$(git log -1 --format=%s)" --latest
