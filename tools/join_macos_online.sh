#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."
mode="${1:---text}"
case "$mode" in
    --text|--voice|--tone-peer|--check-devices) ;;
    *) printf '%s\n' 'Usage: bash tools/join_macos_online.sh [--text|--voice|--tone-peer|--check-devices] [IP:port]' >&2; exit 1 ;;
esac

if [[ "$(uname -s)" != Darwin ]]; then
    printf '%s\n' 'Run this launcher on the Mac that will join the test.' >&2
    exit 1
fi
if ! command -v cargo >/dev/null && [[ -f "$HOME/.cargo/env" ]]; then
    source "$HOME/.cargo/env"
fi
if ! command -v cargo >/dev/null || ! command -v cmake >/dev/null || ! xcode-select -p >/dev/null 2>&1; then
    printf '%s\n' 'The first build needs Rust (cargo), CMake and the Xcode Command Line Tools.' >&2
    exit 1
fi

target="${CARGO_TARGET_DIR:-target}"
address="${2:-}"
if [[ "$mode" != --check-devices ]]; then
    if [[ ! -s club-voice.der ]]; then
        printf '%s\n' 'Place the operator-provided club-voice.der beside Cargo.toml.' >&2
        exit 1
    fi
    if [[ -z "$address" ]]; then
        IFS= read -r address < server-address.txt
    fi
fi
cargo build --release --locked --target-dir "$target" -p club-voice-client \
    --no-default-features --features online,audio-device-probe,media-smoke --example headset_player

if [[ "$mode" == --check-devices ]]; then
    exec "$target/release/examples/headset_player" --check-devices
fi
exec "$target/release/examples/headset_player" --join-online "$address" club-voice.test club-voice.der "$mode"
