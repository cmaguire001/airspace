#!/bin/sh
set -eu

cd "$(dirname "$0")/../../packaging/icons"

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

for size in 16 32 128; do
    for theme in '' -light; do
        base="airspace-${size}${theme}"
        png="$base.png"
        svg="$base.svg"
        [ -f "$png" ] || fail "$png is missing"
        [ -f "$svg" ] || fail "$svg is missing"

        header=$(od -An -tu1 -N 24 "$png" | xargs)
        [ "$header" = "137 80 78 71 13 10 26 10 0 0 0 13 73 72 68 82 0 0 0 $size 0 0 0 $size" ] ||
            fail "$png must have a ${size}x${size} IHDR"

        grep -Fq "viewBox=\"0 0 $size $size\"" "$svg" ||
            fail "$svg must have a $size x $size viewBox"
        grep -Fq "width=\"$size\" height=\"$size\"" "$svg" ||
            fail "$svg must have $size x $size dimensions"
        if grep -Fq 'var(' "$svg"; then
            fail "$svg contains an unresolved CSS variable"
        fi
        case "$theme" in
            '') rim='#A8D5A2' highlight='#DDF5D6' ;;
            -light) rim='#3E6B50' highlight='#24432F' ;;
        esac
        if ! grep -Fq "stroke=\"$rim\"" "$svg" || ! grep -Fq "fill=\"$highlight\"" "$svg"; then
            fail "$svg must use the identity palette"
        fi
    done
done
