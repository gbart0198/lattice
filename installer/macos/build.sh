#!/usr/bin/env bash
# Builds lattice.app and packs it into dist/lattice-<version>-macos.dmg: open the disk image and
# drag lattice into Applications.
#
#   installer/macos/build.sh            # universal binary (Apple silicon and Intel)
#   ARCHS=aarch64 installer/macos/build.sh   # one architecture only, quicker for local tries
#   NO_BUILD=1 installer/macos/build.sh      # package the release binaries already built
#
# The app is signed ad hoc unless CODESIGN_IDENTITY names a Developer ID certificate in the
# keychain. Ad hoc means Gatekeeper asks before the first start, and macOS forgets the
# Accessibility permission after every update (it is tied to the exact signature); the updater
# resets it so the new version can ask again (src/platform/macos/update.rs).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[ -n "$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }
archs=${ARCHS:-aarch64 x86_64}
target_dir=${CARGO_TARGET_DIR:-$root/target}
identity=${CODESIGN_IDENTITY:--}

bins=()
for arch in $archs; do
  triple="$arch-apple-darwin"
  if [ -z "${NO_BUILD:-}" ]; then
    echo "== building lattice $version for $triple"
    # rustup reads rust-toolchain.toml; the target is a no-op once it's installed.
    rustup target add "$triple" >/dev/null
    cargo build --release --locked --bin lattice --target "$triple"
  fi
  bin="$target_dir/$triple/release/lattice"
  [ -x "$bin" ] || { echo "no build at $bin" >&2; exit 1; }
  bins+=("$bin")
done

# build.rs draws the icon into OUT_DIR (lattice.iconset); take the newest.
iconset=$(ls -dt "$target_dir"/*-apple-darwin/release/build/lattice-*/out/lattice.iconset 2>/dev/null | head -n 1 || true)
[ -n "$iconset" ] || { echo "no lattice.iconset under $target_dir (build.rs writes it)" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app="$work/dmg/lattice.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

echo "== lattice.app"
lipo -create "${bins[@]}" -output "$app/Contents/MacOS/lattice"
sed "s/@VERSION@/$version/g" installer/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist" >/dev/null
iconutil -c icns "$iconset" -o "$app/Contents/Resources/lattice.icns"
cp README.md "$app/Contents/Resources/"
codesign --force --sign "$identity" --options runtime --timestamp=none "$app"
codesign --verify --strict "$app"
lipo -info "$app/Contents/MacOS/lattice"

echo "== disk image"
ln -s /Applications "$work/dmg/Applications"
mkdir -p dist
dmg="dist/lattice-$version-macos.dmg"
rm -f "$dmg"
hdiutil create -quiet -volname "lattice $version" -srcfolder "$work/dmg" -fs HFS+ -format UDZO -ov "$dmg"
hdiutil verify -quiet "$dmg"
echo "Built $dmg"
