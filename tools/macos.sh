#!/bin/bash
# Wrap the release binary and its offline catalog for Finder.
set -euo pipefail
app=target/release/Deck.app
contents=$app/Contents
mkdir -p "$contents/MacOS" "$contents/Resources"
cp target/release/deck "$contents/MacOS/"
cp assets/deck.icns "$contents/Resources/"
cp "${1:-dist/known.db}" "$contents/Resources/known.db"
cat > "$contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Deck</string>
    <key>CFBundleIdentifier</key><string>io.github.czearing.deck</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleExecutable</key><string>deck</string>
    <key>CFBundleIconFile</key><string>deck.icns</string>
    <key>CFBundleVersion</key><string>${DECK_BUILD:-1}</string>
    <key>CFBundleShortVersionString</key><string>0.1.${DECK_BUILD:-0}</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
codesign --force --sign - "$app"
