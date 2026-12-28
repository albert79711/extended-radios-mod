#!/usr/bin/env bash
# Build the React UI and the portable Windows builder executable.
#
# Requires Node.js/npm and Rust. On Linux or macOS, cargo-xwin is also required.
# Run ./build.sh first so the builder embeds the current plugin and INI files.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ui="$root/builder/ui"
manifest="$root/builder/Cargo.toml"
target_dir="${BUILDER_TARGET_DIR:-$root/builder/target}"
portable="$root/builder/portable"
plugin="$root/dist/extended-radios.asi"
ini="$root/dist/extended-radios.ini"

fail() {
    echo "build-builder.sh: $*" >&2
    exit 1
}

[[ -s "$plugin" ]] || fail "missing $plugin; run ./build.sh first"
[[ -s "$ini" ]] || fail "missing $ini; run ./build.sh first"
command -v npm >/dev/null 2>&1 || fail "npm is not on PATH"
command -v cargo >/dev/null 2>&1 || fail "cargo is not on PATH"
[[ -f "$manifest" ]] || fail "missing $manifest"

if [[ ! -d "$ui/node_modules" ]]; then
    echo "== installing builder UI dependencies"
    (cd "$ui" && npm ci)
fi

echo "== building builder UI"
(cd "$ui" && npm run build)

case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*|Windows_NT)
        echo "== building portable builder for Windows"
        cargo build --locked --release --manifest-path "$manifest" -p radios-desktop --target-dir "$target_dir"
        exe="$target_dir/release/radios-builder.exe"
        ;;
    *)
        command -v cargo-xwin >/dev/null 2>&1 || fail "cargo-xwin is required for the Windows cross-build"
        echo "== building portable builder for Windows"
        cargo xwin build --locked --release --manifest-path "$manifest" -p radios-desktop \
            --target x86_64-pc-windows-msvc --target-dir "$target_dir"
        exe="$target_dir/x86_64-pc-windows-msvc/release/radios-builder.exe"
        ;;
esac

[[ -s "$exe" ]] || fail "missing built executable: $exe"
mkdir -p "$portable"
cp "$exe" "$portable/radios-builder.exe"
echo "== staged $portable/radios-builder.exe"
( cd "$portable" && ls -l radios-builder.exe && sha256sum radios-builder.exe )
