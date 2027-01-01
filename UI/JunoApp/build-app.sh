#!/bin/bash
# Builds the SwiftUI shell into Juno.app: ./build-app.sh [output.app]
set -euo pipefail
cd "$(dirname "$0")"
. ../../packaging/mac-env.sh
APP="${1:-$PWD/build/Juno.app}"
swift build -c release -Xswiftc -file-prefix-map -Xswiftc "$HOME=~"
rm -rf "$APP"; mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp .build/release/Juno "$APP/Contents/MacOS/Juno"
ROOT="$(cd ../.. && pwd)"
if [ -z "${JUNO_RS:-}" ]; then
  # build the engine from rust/ in this source tree
  (cd "$ROOT/rust" && cargo build --release -p juno-cli)
  ENGINE="${CARGO_TARGET_DIR:-$ROOT/rust/target}/release/juno-rs"
else
  ENGINE="$JUNO_RS"
fi
[ -x "$ENGINE" ] || { echo "juno-rs engine not found: $ENGINE" >&2; exit 1; }
mkdir -p "$APP/Contents/Helpers"; cp "$ENGINE" "$APP/Contents/Helpers/juno-rs"
# debug symbols hold the full paths of the object files
strip -S "$APP/Contents/MacOS/Juno" "$APP/Contents/Helpers/juno-rs"

# the search engine (llama.cpp, pinned and checked) goes inside the app: nothing to download at first launch
LLAMA_URL="https://github.com/ggml-org/llama.cpp/releases/download/b12318/llama-b12318-bin-macos-arm64.tar.gz"
LLAMA_SHA="c8de54b88616af7f76911608905ab4fd2e2343aefcdf997b4823f73ea7341f53"
CACHE="${JUNO_BUILD_CACHE:-$ROOT/.build-cache}"; mkdir -p "$CACHE"
TAR="$CACHE/llama-b12318-macos-arm64.tar.gz"
if [ ! -f "$TAR" ] || [ "$(shasum -a 256 "$TAR" | cut -d' ' -f1)" != "$LLAMA_SHA" ]; then
  curl -fL "$LLAMA_URL" -o "$TAR"
fi
[ "$(shasum -a 256 "$TAR" | cut -d' ' -f1)" = "$LLAMA_SHA" ] || { echo "llama.cpp download does not match its checksum" >&2; exit 1; }
UNPACK="$(mktemp -d)"; tar -xzf "$TAR" -C "$UNPACK"
SERVER="$(find "$UNPACK" -name llama-server -type f | head -1)"
[ -n "$SERVER" ] || { echo "llama-server not in the download" >&2; exit 1; }
mkdir -p "$APP/Contents/Helpers/runtime"
cp -R "$(dirname "$SERVER")" "$APP/Contents/Helpers/runtime/llama"
rm -f "$APP"/Contents/Helpers/runtime/llama/libllama-{batched-bench,bench,cli,completion,fit-params,perplexity,quantize}-impl.dylib
# a licence file among the programs would be an unsigned part of the bundle
mkdir -p "$APP/Contents/Resources/licenses"
mv "$APP/Contents/Helpers/runtime/llama/LICENSE" "$APP/Contents/Resources/licenses/llama.cpp-LICENSE"
rm -rf "$UNPACK"

# text-reading (OCR) models: ./packaging/fetch-ocr.sh fills ocr-models/
OCR="${JUNO_OCR_MODELS:-$ROOT/ocr-models}"
if [ -d "$OCR" ]; then mkdir -p "$APP/Contents/Resources/ocr"; cp "$OCR"/*.onnx "$APP/Contents/Resources/ocr/"; fi

# the search model is too large for git: JUNO_MODELS points at the folder holding embeddinggemma-2/
MODELS="${JUNO_MODELS:-$ROOT/models}"
if [ -d "$MODELS" ]; then mkdir -p "$APP/Contents/Resources/models"; cp -R "$MODELS"/. "$APP/Contents/Resources/models/"; fi

ICONS="$(mktemp -d)/Juno.iconset"; mkdir -p "$ICONS"
for s in 16 32 128 256 512; do
  sips -z $s $s Resources/juno.png --out "$ICONS/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) Resources/juno.png --out "$ICONS/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONS" -o "$APP/Contents/Resources/Juno.icns"

# the version the in-app updater compares against the latest GitHub release
VERSION="${JUNO_VERSION:-$(grep -m1 '^version' "$ROOT/rust/Cargo.toml" | cut -d'"' -f2)}"
cat > "$APP/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Juno</string>
<key>CFBundleDisplayName</key><string>Juno</string>
<key>CFBundleIdentifier</key><string>app.juno.mac</string>
<key>CFBundleExecutable</key><string>Juno</string>
<key>CFBundleIconFile</key><string>Juno</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSPrincipalClass</key><string>NSApplication</string>
</dict></plist>
P
clean_app "$APP"
# sign from the inside out: libraries, then programs, then the app (no --deep)
for f in "$APP"/Contents/Helpers/runtime/llama/*.dylib; do [ -L "$f" ] || codesign --force --sign - "$f"; done
codesign --force --sign - "$APP/Contents/Helpers/runtime/llama/llama-server"
codesign --force --sign - "$APP/Contents/Helpers/juno-rs"
codesign --force --sign - "$APP"
codesign --verify --strict "$APP"
echo "Built $APP"
