#!/bin/sh
set -eu
cd "$(dirname "$0")"
fail() { printf '%s\n' "$*" >&2; exit 1; }
case "$(uname -s):${1-}:$#" in
    Darwin::0|Darwin:--dmg:1|Darwin:--signed-dmg:1|Linux:--tar.gz:1) ;;
    *) fail "Usage: sh $0 [--dmg | --signed-dmg (macOS) | --tar.gz (Linux)]; no argument builds a macOS .app." ;;
esac
identity=${SIGN_IDENTITY:--}
if [ "${1-}" = --signed-dmg ]; then
    case "${SIGN_IDENTITY-}" in
        -) fail "make signed-dmg does not support ad hoc signing (SIGN_IDENTITY=-)." ;;
        '') identities=$(security find-identity -v -p codesigning) ||
                fail "Could not list macOS code signing identities."
            if identity=$(printf '%s\n' "$identities" | awk '
                /^[[:space:]]*[0-9]+\)[[:space:]]+[[:xdigit:]]+[[:space:]]+"Developer ID Application: / &&
                    length($2) == 40 && !seen[$2]++ { count++; hash = $2 }
                END {
                    if (count == 0) exit 2
                    if (count > 1) exit 3
                    print hash
                }'); then
                :
            else
                case "$?" in
                    2) fail "No valid Developer ID Application signing identity found. Install one with its private key or set SIGN_IDENTITY." ;;
                    3) fail "Multiple Developer ID Application signing identities found. Use security find-identity -v -p codesigning and set SIGN_IDENTITY to the desired identity." ;;
                    *) fail "Could not select a macOS code signing identity." ;;
                esac
            fi ;;
    esac
fi
binary="${CARGO_TARGET_DIR:-target}/release/fterm"
[ -x "$binary" ] || fail "Release binary not found at $binary. Run make release first."
version=$(sed -n 's/^version = "\([0-9][0-9.]*\)"$/\1/p' Cargo.toml)
case "$version" in
    ''|*[!0-9.]*) fail "Cannot read the release version from Cargo.toml." ;;
esac
reported=$("$binary" --version)
case "$reported" in
    "fterm $version ("*")") ;;
    *) fail "Expected fterm $version, but the release binary reports: $reported. Run make release first." ;;
esac
mkdir -p target
arch=$(uname -m)
copy_licenses() {
    cp vendor/warp/LICENSE-AGPL "$1/Warp-AGPL.txt"
    cp vendor/warp/LICENSE-MIT "$1/WarpUI-MIT.txt"
    cp vendor/warp/app/assets/bundled/fonts/roboto/LICENSE.txt "$1/Roboto-LICENSE.txt"
    cp vendor/alacritty/LICENSE-APACHE "$1/Alacritty-Apache.txt"
    cp vendor/alacritty/LICENSE-MIT "$1/Alacritty-MIT.txt"
}
case "${1-}" in
    --tar.gz) stage=$(mktemp -d "$PWD/target/fterm-tar.XXXXXXXX")
        trap 'rm -r "$stage"' EXIT
        package="fterm-$version-linux-$arch"
        mkdir -p "$stage/$package/licenses"
        cp "$binary" README.md README.zh-CN.md LICENSE "$stage/$package/"
        copy_licenses "$stage/$package/licenses"
        tar -czf "$stage/$package.tar.gz" -C "$stage" "$package"
        gzip -t "$stage/$package.tar.gz"
        mv -f "$stage/$package.tar.gz" "target/$package.tar.gz"
        printf '%s\n' "$PWD/target/$package.tar.gz"
        exit ;;
    "") stage=$(mktemp -d "${TMPDIR:-/tmp}/fterm.XXXXXXXX")
        app="$stage/fterm.app" ;;
    --dmg|--signed-dmg) stage=$(mktemp -d "$PWD/target/fterm-dmg.XXXXXXXX")
        trap 'rm -r "$stage"' EXIT
        app="$stage/payload/fterm.app" ;;
esac
contents="$app/Contents"
resources="$contents/Resources"
mkdir -p "$contents/MacOS" "$resources"
cp "$binary" "$contents/MacOS/fterm"
icons="$stage/fterm.iconset"
mkdir -p "$icons"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" assets/fterm.png --out "$icons/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" assets/fterm.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$resources/fterm.icns"
rm -r "$icons"
copy_licenses "$resources"
build=$(sed -n 's/^bundle-build = \([0-9][0-9]*\)$/\1/p' Cargo.toml)
[ -n "$build" ] || fail "Cannot read the macOS bundle build from Cargo.toml."
plist="$contents/Info.plist"
plutil -create xml1 "$plist"
plutil -insert CFBundleExecutable -string fterm "$plist"
plutil -insert CFBundleName -string fterm "$plist"
plutil -insert CFBundleDisplayName -string fterm "$plist"
plutil -insert CFBundleIconFile -string fterm.icns "$plist"
plutil -insert CFBundleIdentifier -string local.fterm.terminal "$plist"
plutil -insert CFBundlePackageType -string APPL "$plist"
plutil -insert CFBundleShortVersionString -string "$version" "$plist"
plutil -insert CFBundleVersion -string "$build" "$plist"
plutil -insert NSHighResolutionCapable -bool YES "$plist"
if [ "$identity" = - ]; then
    codesign --force --sign - "$app"
else
    codesign --force --options runtime --timestamp --sign "$identity" "$app"
fi
codesign --verify --strict "$app"
"$contents/MacOS/fterm" --version
if [ "${1-}" = --dmg ] || [ "${1-}" = --signed-dmg ]; then
    ln -s /Applications "$stage/payload/Applications"
    image="$stage/fterm.dmg"
    hdiutil create -volname fterm -srcfolder "$stage/payload" -format UDZO -fs HFS+ "$image"
    if [ "$identity" != - ]; then
        codesign --timestamp --sign "$identity" "$image"
        codesign --verify --strict "$image"
    fi
    hdiutil verify "$image"
    package="fterm-$version-macos-$arch.dmg"
    mv -f "$image" "target/$package"
    printf '%s\n' "$PWD/target/$package"
else
    printf '%s\n' "$app"
fi
