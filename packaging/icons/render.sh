#!/bin/sh
set -eu

cd "$(dirname "$0")"
for svg in ./*.svg; do
    magick -background none "$svg" -strip "PNG32:${svg%.svg}.png"
done
