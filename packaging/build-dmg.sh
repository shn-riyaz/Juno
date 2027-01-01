#!/bin/bash
# Builds Juno.app and a drag-to-Applications Juno.dmg in ../dist
set -euo pipefail
. "$(dirname "$0")/mac-env.sh"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="$ROOT/dist"; APP="$DIST/Juno.app"; VER=$(grep -m1 '^version' "$ROOT/rust/Cargo.toml" | cut -d'"' -f2)
rm -rf "$DIST"; mkdir -p "$DIST"
# the app is the SwiftUI shell kept in UI/JunoApp
"$ROOT/UI/JunoApp/build-app.sh" "$APP"
# --- the slide-to-install helper app
(cd "$ROOT/installer" && cargo build --release)
INST="$DIST/Install Juno.app"; mkdir -p "$INST/Contents/MacOS" "$INST/Contents/Resources"
cp "${CARGO_TARGET_DIR:-$ROOT/installer/target}/release/installer" "$INST/Contents/MacOS/installer"
strip -S "$INST/Contents/MacOS/installer"
ICONS="$DIST/Inst.iconset"; mkdir "$ICONS"; python3 "$ROOT/packaging/make-icon.py" "$ROOT/juno/assets/juno.png" "$DIST/inst.png"
for s in 16 32 128 256 512; do
  sips -z $s $s "$DIST/inst.png" --out "$ICONS/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) "$DIST/inst.png" --out "$ICONS/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONS" -o "$INST/Contents/Resources/Juno.icns"; rm -rf "$ICONS" "$DIST/inst.png"
cat > "$INST/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Install Juno</string>
<key>CFBundleIdentifier</key><string>app.juno.mac.installer</string>
<key>CFBundleExecutable</key><string>installer</string>
<key>CFBundleIconFile</key><string>Juno</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VER</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
P
clean_app "$INST"
codesign --force --deep --sign - "$INST"

# --- the drag-to-install window: background, icon positions, then a compressed image
VOL="Install Juno"; RW="$DIST/rw.dmg"; MNT="/Volumes/$VOL"
hdiutil detach "$MNT" -quiet 2>/dev/null || true
BG="$DIST/bg"; mkdir "$BG"; python3 "$ROOT/packaging/make-background.py" "$BG"
tiffutil -cat "$BG/bg.png" "$BG/bg@2x.png" -out "$BG/background.tiff" 2>/dev/null || cp "$BG/bg.png" "$BG/background.tiff"
hdiutil create -size 480m -fs HFS+ -volname "$VOL" -ov "$RW" >/dev/null
hdiutil attach "$RW" -noverify -nobrowse -quiet -mountpoint "$MNT"
mkdir "$MNT/.payload"; cp -R "$APP" "$MNT/.payload/"; cp -R "$INST" "$MNT/"
mkdir "$MNT/.background"; cp "$BG/background.tiff" "$MNT/.background/background.tiff"
osascript <<S
tell application "Finder"
  tell disk "$VOL"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {200, 120, 860, 520}
    set opts to the icon view options of container window
    set arrangement of opts to not arranged
    set icon size of opts to 160
    set text size of opts to 13
    set background picture of opts to file ".background:background.tiff"
    set position of item "Install Juno.app" of container window to {330, 210}
    update without registering applications
    delay 2
    close
  end tell
end tell
S
sync; sleep 2
hdiutil detach "$MNT" -quiet || { sleep 3; hdiutil detach "$MNT" -force -quiet; }
hdiutil convert "$RW" -format UDZO -imagekey zlib-level=9 -o "$DIST/Juno-$VER-macos-arm64.dmg" >/dev/null
rm -rf "$RW" "$BG"; echo "Built $DIST/Juno-$VER-macos-arm64.dmg"
