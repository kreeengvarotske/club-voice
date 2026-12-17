#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != Darwin ]]; then
    printf '%s\n' 'The desktop .app must be built on macOS with the Apple SDK.' >&2
    exit 1
fi

case "$(uname -m)" in
    arm64) architecture=arm64; rust_target=aarch64-apple-darwin ;;
    x86_64) architecture=x86_64; rust_target=x86_64-apple-darwin ;;
    *) printf '%s\n' 'Unsupported macOS architecture.' >&2; exit 1 ;;
esac

root="$(cd -- "$(dirname -- "$0")/.." && pwd)"
cd "$root"
for tool in cargo cmake xcrun plutil codesign ditto; do
    command -v "$tool" >/dev/null || { printf 'Missing %s\n' "$tool" >&2; exit 1; }
done
xcrun --sdk macosx --show-sdk-path >/dev/null

target="${CARGO_TARGET_DIR:-$root/target/macos-desktop}"
case "$target" in
    /*) ;;
    *) target="$root/$target" ;;
esac
cargo build --locked --release --manifest-path spikes/ui-shell/Cargo.toml \
    --target-dir "$target" --target "$rust_target" --package cv-shell-egui

binary="$target/$rust_target/release/cv-shell-egui"
xcrun lipo "$binary" -verify_arch "$architecture"

output="$target/dist"
mkdir -p "$output"
stage="$(mktemp -d "$output/.club-voice.XXXXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
app="$stage/Club Voice.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp crates/client/NNNOISELESS-LICENSE.txt "$app/Contents/Resources/"
install -m 755 "$binary" "$app/Contents/MacOS/Club Voice"
cp tools/macos/Info.plist "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
codesign --sign - "$app"
codesign --verify --strict "$app"

name="Club-Voice-macOS-$architecture.zip"
ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/$name"
mv -f -- "$stage/$name" "$output/$name"
printf '\n%s\n' "$output/$name"
