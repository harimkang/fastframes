#!/bin/sh
# Copies the text fonts the showcase uses from elsewhere in this repository
# into assets/, because a document may only read files inside its own
# directory:
#
#   assets/Pretendard-Bold.otf         from examples/short-9x16/fonts
#   assets/Pretendard-Regular.otf      from examples/short-9x16/fonts
#   assets/NotoSansArabic-subset.ttf   from crates/text/tests/fonts
#
# The emoji font is committed in fonts/ next to this script.
#
# Usage: ./make-assets.sh [output directory]   (default: assets/ next to this script)
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=${1:-"$here/assets"}
mkdir -p "$out"

cp "$root/examples/short-9x16/fonts/Pretendard-Bold.otf" \
   "$root/examples/short-9x16/fonts/Pretendard-Regular.otf" \
   "$root/crates/text/tests/fonts/NotoSansArabic-subset.ttf" "$out/"

echo "wrote $out/Pretendard-Bold.otf, $out/Pretendard-Regular.otf and $out/NotoSansArabic-subset.ttf"
