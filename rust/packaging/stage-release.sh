#!/usr/bin/env bash
# Build (or accept) the Rust desktop binary and stage a non-installing artifact.
# This script never writes outside --output, apart from Cargo's normal target dir.
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: stage-release.sh --output DIR [--platform linux|macos] [--binary PATH]

Stages mtga-draft-tool without installing it.  If --binary is omitted, builds
mtga_app in release mode with Cargo.  --platform defaults to the host platform.
Linux artifacts include a Freedesktop desktop entry; macOS artifacts contain
only the native executable.  DIR must not already exist.
USAGE
}

output=''
platform=''
binary=''
while (($#)); do
    case "$1" in
        --output) output=${2:?--output requires a directory}; shift 2 ;;
        --platform) platform=${2:?--platform requires linux or macos}; shift 2 ;;
        --binary) binary=${2:?--binary requires a path}; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) printf 'error: unknown argument: %s\n' "$1" >&2; usage >&2; exit 2 ;;
    esac
done

[[ -n "$output" ]] || { printf 'error: --output is required\n' >&2; usage >&2; exit 2; }
case "$platform" in
    '')
        case "$(uname -s)" in
            Linux) platform=linux ;;
            Darwin) platform=macos ;;
            *) printf 'error: specify --platform for this host\n' >&2; exit 2 ;;
        esac ;;
    linux|macos) ;;
    *) printf 'error: --platform must be linux or macos\n' >&2; exit 2 ;;
esac

if [[ -e "$output" ]]; then
    printf 'error: output path already exists: %s\n' "$output" >&2
    exit 1
fi

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
rust_dir=$(cd -- "$script_dir/.." && pwd)
if [[ -z "$binary" ]]; then
    (cd "$rust_dir" && cargo build --locked --release -p mtga_app)
    binary="$rust_dir/target/release/mtga_app"
fi
[[ -f "$binary" && -x "$binary" ]] || {
    printf 'error: executable binary not found: %s\n' "$binary" >&2
    exit 1
}

mkdir -p "$output/bin"
install -m 0755 "$binary" "$output/bin/mtga-draft-tool"
if [[ "$platform" == linux ]]; then
    mkdir -p "$output/share/applications"
    cat > "$output/share/applications/mtga-draft-tool.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=MTGA Draft Tool
Comment=Read-only MTG Arena draft companion
Exec=mtga-draft-tool
Terminal=false
Categories=Game;Utility;
StartupWMClass=mtga-draft-tool
DESKTOP
fi
printf 'Staged %s artifact at %s\n' "$platform" "$output"
