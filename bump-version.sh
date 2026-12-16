#!/bin/sh
set -eu
cd "$(dirname "$0")"

fail() { printf '%s\n' "$*" >&2; exit 1; }
valid_version() {
    case "$1" in ''|*[!0-9.]*) return 1 ;; esac
    printf '%s\n' "$1" | grep -Eq '^(0|[1-9][0-9]{0,3})\.(0|[1-9][0-9]?)\.(0|[1-9][0-9]?)$'
}

[ "$#" -eq 1 ] || fail "Usage: sh $0 <major.minor.patch>"
new=$1
valid_version "$new" || fail "Invalid release version: $new (expected major.minor.patch)"
old=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
build=$(sed -n 's/^bundle-build = \([0-9][0-9]*\)$/\1/p' Cargo.toml)
valid_version "$old" || fail "Cannot read the current package version from Cargo.toml."
case "$build" in
    ''|0*|*[!0-9]*) fail "Cannot read the current bundle build from Cargo.toml." ;;
esac
awk -v old="$old" -v new="$new" 'BEGIN {
    split(old, a, "."); split(new, b, ".");
    for (i = 1; i <= 3; i++)
        if (a[i] + 0 != b[i] + 0)
            exit !(b[i] + 0 > a[i] + 0);
    exit 1;
}' || fail "New version must be greater than $old."

stage=$(mktemp -d "$PWD/.fterm-version.XXXXXXXX")
trap 'rm -r "$stage"' EXIT
sed -e "s/^version = \".*\"$/version = \"$new\"/" \
    -e "s/^bundle-build = $build$/bundle-build = $((build + 1))/" Cargo.toml > "$stage/Cargo.toml"
awk -v old="$old" -v new="$new" '
    $0 == "name = \"fterm\"" {
        print;
        if (getline != 1 || $0 != "version = \"" old "\"")
            exit 1;
        $0 = "version = \"" new "\"";
        changed++;
    }
    { print }
    END { if (changed != 1) exit 1 }
' Cargo.lock > "$stage/Cargo.lock" || fail "Cargo.lock does not match fterm $old."
case "$(head -n 1 SPEC.md)" in
    "# fterm v${old}："*) ;;
    *) fail "The SPEC.md heading does not match fterm $old." ;;
esac
sed "1s/^# fterm v[0-9.]*/# fterm v$new/" SPEC.md > "$stage/SPEC.md"

for path in Cargo.toml Cargo.lock SPEC.md; do
    mv "$stage/$path" "$path"
done
printf 'fterm %s -> %s (macOS build %s)\n' "$old" "$new" "$((build + 1))"
