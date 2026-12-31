#!/usr/bin/env bash
# Packs a release build for one target (docs/automated-builds.md).
#
#   scripts/package-build.sh TARGET NAME OUT
#
#   TARGET  the Rust target triple; its programs are in crates/target/TARGET/release
#   NAME    the archive's name without its extension, and the directory inside it
#   OUT     the directory that receives the archive; made when absent
#
# Writes OUT/NAME.zip for a Windows target and OUT/NAME.tar.gz for any other, and prints its path.
# The archive holds the programs, LICENSE, NOTICE and, in licenses/, the licence files of each
# crate from outside the repository that the programs link.
set -euo pipefail

if [ $# -ne 3 ]; then
    echo "usage: package-build.sh TARGET NAME OUT" >&2; exit 2
fi
target=$1 name=$2
root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$3"
out=$(cd "$3" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
stage=$work/$name
mkdir -p "$stage/licenses"

# copy_licences: copies the licence files of each linked outside crate to $stage/licenses.
# No parameters.  Fails when a crate has no licence file, so an archive never omits one silently.
copy_licences() {
    local home crates crate version dir file found
    home=${CARGO_HOME:-$HOME/.cargo}
    home=${home//\\//}    # a Windows path, with the separators the pattern below needs
    # cargo tree prints "NAME vVERSION"; a workspace crate also has its path, in parentheses.
    crates=$(cd "$root/crates" && cargo tree --locked -p solstice -p solstice-as400-panel \
        -e normal --target "$target" --prefix none --no-dedupe | grep -v '^solstice' | sort -u)
    while read -r crate version _; do
        [ -n "$crate" ] || continue
        found=0
        for dir in "$home"/registry/src/*/"$crate-${version#v}"; do
            for file in "$dir"/LICENSE* "$dir"/COPYING* "$dir"/license*; do
                [ -f "$file" ] || continue
                cp "$file" "$stage/licenses/$crate-$(basename "$file")"
                found=1
            done
        done
        if [ "$found" -eq 0 ]; then
            echo "package-build: no licence file for $crate $version" >&2; return 1
        fi
    done <<< "$crates"
}

exe=""
case $target in *windows*) exe=.exe ;; esac
for program in solstice solstice-as400-panel; do
    cp "$root/crates/target/$target/release/$program$exe" "$stage/"
done
cp "$root/LICENSE" "$root/NOTICE" "$stage/"
copy_licences

cd "$work"
case $target in
    *windows*) archive=$out/$name.zip; rm -f "$archive"; 7z a -bso0 "$archive" "$name" ;;
    *) archive=$out/$name.tar.gz; tar -czf "$archive" "$name" ;;
esac
echo "$archive"
