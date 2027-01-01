#!/bin/bash
# Install or update Juno on a Mac. Run it again to update:
#
#   curl -fsSL https://raw.githubusercontent.com/shn-riyaz/Juno/main/install.sh | bash
#
# A file downloaded with curl is not marked as quarantined, so Gatekeeper does not block the unsigned app.
#
# To install from a file you already have (a .zip or .dmg), pass its path or a download URL:
#
#   bash install.sh ~/Downloads/Juno-3.0.0-macos-arm64.dmg
#
# Apple silicon with macOS 14 or newer gets the newest Juno. Intel Macs and macOS 12 or 13 get 0.2.5, the last version
# that runs there.
#
#   JUNO_VERSION=1.2.3   install that release instead of the latest
#   JUNO_DIR=~/Apps      install there instead of /Applications (or ~/Applications when /Applications is not writable)
set -euo pipefail

REPO=shn-riyaz/Juno
[ "$(uname -s)" = Darwin ] || { echo "Juno's installer is for macOS." >&2; exit 1; }

if [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ] && [ "$(sw_vers -productVersion | cut -d. -f1)" -ge 14 ]; then
  asset='macos-arm64\.dmg'
else
  asset='macos-universal\.zip'
fi

src="${1:-}"
src_clean="${src%%\?*}"
if [ -z "$src" ]; then
  if [ -n "${JUNO_VERSION:-}" ]; then
    api="https://api.github.com/repos/$REPO/releases/tags/v${JUNO_VERSION#v}"
  else
    api="https://api.github.com/repos/$REPO/releases?per_page=100"
  fi
  auth=()
  [ -z "${GITHUB_TOKEN:-}" ] || auth=(-H "Authorization: Bearer $GITHUB_TOKEN")

  echo "Looking for the Juno release..."
  release="$(curl -fsSL ${auth[@]+"${auth[@]}"} "$api")" || { echo "Could not read $api" >&2; exit 1; }
  url="$(printf '%s' "$release" | ASSET="$asset" /usr/bin/perl -MJSON::PP -0777 -ne '
    my $data = eval { decode_json($_) };
    exit 1 unless $data;
    my @releases = ref($data) eq "ARRAY" ? @$data : ($data);
    for my $r (@releases) {
      next if $r->{draft};
      for my $a (@{$r->{assets} || []}) {
        if (($a->{name} || "") =~ /$ENV{ASSET}$/ && $a->{browser_download_url}) {
          print $a->{browser_download_url}, "\n";
          exit 0;
        }
      }
    }
  ')"
  [ -n "$url" ] || { echo "No release with a download for this Mac was found." >&2; exit 1; }
  version="$(basename "${url%%\?*}" | sed 's/^Juno-\(.*\)-macos-.*$/\1/')"
else
  version="$(basename "$src_clean" | sed -n 's/^Juno-\(.*\)-macos-.*$/\1/p')"
  version="${version:-local}"
fi

if [ -n "${JUNO_DIR:-}" ]; then dir="$JUNO_DIR"
elif [ -w /Applications ]; then dir=/Applications
else dir="$HOME/Applications"; fi
mkdir -p "$dir"
dest="$dir/Juno.app"

if [ -d "$dest" ]; then
  have="$(defaults read "$dest/Contents/Info" CFBundleShortVersionString 2>/dev/null || echo unknown)"
  echo "Installed: Juno $have. Latest: Juno $version."
fi

tmp="$(mktemp -d)"
mnt=""
cleanup() {
  if [ -n "$mnt" ] && [ -d "$mnt" ]; then
    hdiutil detach "$mnt" >/dev/null 2>&1 || hdiutil detach -force "$mnt" >/dev/null 2>&1 || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT

case "$src" in
  http://*|https://*)
    fname="$(basename "$src_clean")"
    [ -n "$fname" ] || fname="Juno.zip"
    echo "Downloading Juno $version..."
    curl -fL --progress-bar -o "$tmp/$fname" "$src"
    src="$tmp/$fname"
    src_clean="$src" ;;
  "")
    echo "Downloading Juno $version (a few hundred MB)..."
    src="$tmp/$(basename "$url")"
    curl -fL --progress-bar -o "$src" "$url"
    src_clean="$src" ;;
  *) [ -f "$src" ] || { echo "No such file: $src" >&2; exit 1; } ;;
esac
case "$src_clean" in
  *.dmg)
    mnt="$tmp/mnt"; mkdir -p "$mnt"
    hdiutil attach "$src" -nobrowse -readonly -mountpoint "$mnt" >/dev/null
    app="$(find "$mnt" -maxdepth 2 -name Juno.app -print | sed -n '1p')"
    [ -n "$app" ] || { echo "The disk image does not hold Juno.app." >&2; exit 1; }
    ditto "$app" "$tmp/Juno.app"
    hdiutil detach "$mnt" >/dev/null
    mnt="" ;;
  *) ditto -x -k "$src" "$tmp" ;;
esac
[ -d "$tmp/Juno.app" ] || { echo "The download does not hold Juno.app." >&2; exit 1; }

juno_pids() {
  for target in "$dest" /Applications/Juno.app "$HOME/Applications/Juno.app"; do
    pgrep -f "$target/Contents/" 2>/dev/null || true
  done
}

if [ -n "$(juno_pids)" ]; then
  echo "Closing the running Juno..."
  for target in "$dest" /Applications/Juno.app "$HOME/Applications/Juno.app"; do
    pkill -f "$target/Contents/" 2>/dev/null || true
  done
  for _ in $(seq 1 12); do
    [ -z "$(juno_pids)" ] && break
    sleep 0.5
  done
  if [ -n "$(juno_pids)" ]; then
    for target in "$dest" /Applications/Juno.app "$HOME/Applications/Juno.app"; do
      pkill -9 -f "$target/Contents/" 2>/dev/null || true
    done
    sleep 0.5
  fi
fi

rm -rf "$dest"
mv "$tmp/Juno.app" "$dest"
xattr -cr "$dest"
codesign --verify --deep "$dest" 2>/dev/null || codesign --force --deep -s - "$dest"

echo "Installed Juno $version in $dir."
open "$dest"
