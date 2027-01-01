# Sourced by the Mac build scripts (UI/JunoApp/build-app.sh, packaging/build-dmg.sh) and the release workflow.
JUNO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
# the bundled onnxruntime needs macOS 13.4 or newer
export MACOSX_DEPLOYMENT_TARGET=14.0
if [ -z "${JUNO_MAC_ENV:-}" ]; then
  export JUNO_MAC_ENV=1
  # onnxruntime calls clang's __isPlatformVersionAtLeast, which Rust's own runtime lacks
  RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=$(clang -print-file-name=libclang_rt.osx.a)"
  # Keep this Mac's folders (and so the user name) out of the programs: the compiler writes source paths into them.
  # RUSTFLAGS is split at spaces, so a folder with a space in its name is left as it is; clean_app finds it then.
  case "$HOME" in *" "*) ;; *) RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$HOME=~" ;; esac
  case "$JUNO_ROOT" in *" "*) ;; *) RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$JUNO_ROOT=juno" ;; esac
  export RUSTFLAGS
fi

# clean_app APP: stops the build when a file in APP still names this Mac's home folder.
# GitHub's Macs are skipped: everyone's is /Users/runner, and ONNX Runtime, built there too, names it.
clean_app() {
  [ "$HOME" != /Users/runner ] || return 0
  local found
  found="$(grep -rlaF "$HOME/" "$1" || true)"
  [ -z "$found" ] || { printf 'Your home folder is named inside:\n%s\n' "$found" >&2; return 1; }
}
