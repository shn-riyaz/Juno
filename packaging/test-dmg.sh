#!/bin/bash
# Checks a built .dmg the way a new user meets it: packaging/test-dmg.sh Juno-1.2.3-macos-arm64.dmg
# Copies Juno.app out of the image, checks its signature, then runs the app's self-test and tests/serve_test.py on
# made-up files in a scratch data folder. Needs: pip install pillow python-docx python-pptx openpyxl reportlab imageio-ffmpeg
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d /tmp/juno-test.XXXXXX)"; MNT="$WORK/mnt"; mkdir "$MNT"
LLM=""
trap '[ -z "$LLM" ] || kill "$LLM"; hdiutil detach "$MNT" -quiet -force 2>/dev/null || true; rm -rf "$WORK"' EXIT

hdiutil attach "$1" -nobrowse -readonly -mountpoint "$MNT" >/dev/null
[ -d "$MNT/Install Juno.app" ]
codesign --verify --deep --strict "$MNT/Install Juno.app"
ditto "$MNT/.payload/Juno.app" "$WORK/Juno.app"
codesign --verify --deep --strict "$WORK/Juno.app"
ENGINE="$WORK/Juno.app/Contents/Helpers/juno-rs"

python3 "$ROOT/tests/fake_llm.py" 8099 & LLM=$!

echo "== engine"
python3 "$ROOT/tests/make_testfiles.py" "$WORK/made"
mkdir "$WORK/engine"
export JUNO_HOME="$WORK/engine"
"$ENGINE" settings set "tracked_folders=[\"$WORK/made/files\"]" provider='"compatible"' compatible_base_url='"http://127.0.0.1:8099/v1"' model='"test"' >/dev/null
"$ENGINE" index --quiet
python3 "$ROOT/tests/serve_test.py" "$ENGINE"

echo "== app"
mkdir "$WORK/app" "$WORK/docs"
echo "Quarterly budget. The marketing department exceeded its allocation by nine percent because of the harvest campaign." > "$WORK/docs/budget.txt"
echo "The plan for the garden: plant the tomatoes in May." > "$WORK/docs/garden plan.txt"
echo "Travel plan: the train to the coast leaves at nine." > "$WORK/docs/travel plan.txt"
JUNO_HOME="$WORK/app" JUNO_TEST_DOCS="$WORK/docs" JUNO_TEST_PORT=8099 "$WORK/Juno.app/Contents/MacOS/Juno" --selftest
