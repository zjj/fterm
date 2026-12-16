#!/bin/sh
set -eu
cd "$(dirname "$0")"
test -x target/release/fterm
case "${1-}" in
    "") stage=$(mktemp -d "${TMPDIR:-/tmp}/fterm.XXXXXXXX")
        app="$stage/fterm.app" ;;
    --dmg) stage=$(mktemp -d "$PWD/target/fterm-dmg.XXXXXXXX")
        trap 'rm -r "$stage"' EXIT
        app="$stage/payload/fterm.app" ;;
    *) printf 'Usage: %s [--dmg]\n' "$0" >&2; exit 2 ;;
esac
contents="$app/Contents"
resources="$contents/Resources"
mkdir -p "$contents/MacOS" "$resources"
cp target/release/fterm "$contents/MacOS/fterm"
icons="$stage/fterm.iconset"
mkdir -p "$icons"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" assets/fterm.png --out "$icons/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" assets/fterm.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$resources/fterm.icns"
rm -r "$icons"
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
plutil -insert CFBundleShortVersionString -string 0.5.1 "$plist"
plutil -insert CFBundleVersion -string 6 "$plist"
plutil -insert NSHighResolutionCapable -bool YES "$plist"
identity=${SIGN_IDENTITY:--}
if [ "$identity" = - ]; then
    codesign --force --sign - "$app"
else
    codesign --force --options runtime --timestamp --sign "$identity" "$app"
fi
codesign --verify --strict "$app"
"$contents/MacOS/fterm" --version
if [ "${1-}" = --dmg ]; then
    ln -s /Applications "$stage/payload/Applications"
    image="$stage/fterm.dmg"
    hdiutil create -volname fterm -srcfolder "$stage/payload" -format UDZO -fs HFS+ "$image"
    if [ "$identity" != - ]; then
        codesign --timestamp --sign "$identity" "$image"
        codesign --verify --strict "$image"
    fi
    hdiutil verify "$image"
    mv -f "$image" target/fterm.dmg
    printf '%s\n' "$PWD/target/fterm.dmg"
else
    printf '%s\n' "$app"
fi
