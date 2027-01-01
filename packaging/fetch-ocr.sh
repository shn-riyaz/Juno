#!/bin/bash
# Fetches Juno's three OCR models from the v0.2.5 Windows release, so the Mac and Windows apps read text the same way.
# Usage: packaging/fetch-ocr.sh [target-folder]   (default: ocr-models/ in the repository root; not kept in git)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="${1:-$ROOT/ocr-models}"
ZIP_SHA=cadc1f6cfbfe1eeebd0af9940b68601ec11a4f5a0d8dc50a9bfaa80dd3e9444f
MODELS=(
  "PP-OCRv6_det_small.onnx 090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f"
  "PP-OCRv6_rec_small.onnx 6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884"
  "ch_ppocr_mobile_v2.0_cls_mobile.onnx e47acedf663230f8863ff1ab0e64dd2d82b838fceb5957146dab185a89d6215c"
)
ok() { [ "$(shasum -a 256 "$2" 2>/dev/null | cut -d' ' -f1)" = "$1" ]; }

have=1
for m in "${MODELS[@]}"; do set -- $m; ok "$2" "$TARGET/$1" || have=0; done
[ "$have" = 1 ] && { echo "OCR models already in $TARGET"; exit 0; }

WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT
gh release download v0.2.5 -R shn-riyaz/Juno -p 'Juno-0.2.5-win64.zip' -D "$WORK"
ok "$ZIP_SHA" "$WORK/Juno-0.2.5-win64.zip" || { echo "The release zip does not match its pinned SHA-256" >&2; exit 1; }
mkdir -p "$TARGET"
for m in "${MODELS[@]}"; do
  set -- $m
  unzip -o -j -q "$WORK/Juno-0.2.5-win64.zip" "Juno-0.2.5-win64/ocr/$1" -d "$TARGET"
  ok "$2" "$TARGET/$1" || { echo "$1 does not match its pinned SHA-256" >&2; rm -f "$TARGET/$1"; exit 1; }
done
echo "OCR models in $TARGET"
