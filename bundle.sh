#!/bin/sh
set -eu
cd "$(dirname "$0")"
test -x target/release/fterm
stage=$(mktemp -d "${TMPDIR:-/tmp}/fterm.XXXXXXXX")
app="$stage/fterm.app"
contents="$app/Contents"
resources="$contents/Resources"
mkdir -p "$contents/MacOS" "$resources"
cp target/release/fterm "$contents/MacOS/fterm"
icons=target/fterm.iconset
mkdir -p "$icons"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" assets/fterm.png --out "$icons/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" assets/fterm.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$resources/fterm.icns"
cp vendor/warp/LICENSE-AGPL "$resources/Warp-AGPL.txt"
cp vendor/warp/LICENSE-MIT "$resources/WarpUI-MIT.txt"
cp vendor/warp/app/assets/bundled/fonts/roboto/LICENSE.txt "$resources/Roboto-LICENSE.txt"
cp vendor/alacritty/LICENSE-APACHE "$resources/Alacritty-Apache.txt"
cp vendor/alacritty/LICENSE-MIT "$resources/Alacritty-MIT.txt"
plist="$contents/Info.plist"
plutil -create xml1 "$plist"
plutil -insert CFBundleExecutable -string fterm "$plist"
plutil -insert CFBundleName -string fterm "$plist"
plutil -insert CFBundleDisplayName -string fterm "$plist"
plutil -insert CFBundleIconFile -string fterm.icns "$plist"
plutil -insert CFBundleIdentifier -string local.fterm.terminal "$plist"
plutil -insert CFBundlePackageType -string APPL "$plist"
plutil -insert CFBundleShortVersionString -string 0.2.0 "$plist"
plutil -insert CFBundleVersion -string 2 "$plist"
plutil -insert NSHighResolutionCapable -bool YES "$plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
"$contents/MacOS/fterm" --version
printf '%s\n' "$app"
