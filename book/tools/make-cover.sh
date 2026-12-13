#!/usr/bin/env bash
# Render a wraparound POD cover (back + spine + front) for one book/publisher/market.
# Usage: make-cover.sh <book> <publisher> <country> <trim_w_in> <trim_h_in> <interior_base.pdf> <out.pdf>
#
# Spine width comes from the interior's page count and the publisher's paper
# caliper, so the cover must be built after the interior base.
set -euo pipefail

book=$1
publisher=$2
country=$3
trimw=$4
trimh=$5
base=$6
out=$7

cfg="config/$book.yaml"
tpl="templates/cover.tex.in"
here=$(dirname "$0")

# --- title/author from config (free text) ---
cfgstr() { awk -v k="^$1:" 'tolower($0)~tolower(k){sub(/^[^:]*: */,""); gsub(/"/,""); sub(/[ \t\r]+$/,""); print; exit}' "$cfg"; }
title=$(cfgstr title);  : "${title:=$book}"
author=$(cfgstr author); : "${author:=Unknown}"

# Escape sed-replacement metacharacters in free text.
esc() { printf '%s' "$1" | sed -e 's/[&\\|]/\\&/g'; }
title_e=$(esc "$title")
author_e=$(esc "$author")

# --- per-publisher paper caliper (inches/page, B&W white paper) ---
# Figures from each vendor's spine/cover spec; adjust if paper stock changes.
case "$publisher" in
  KDP)         thick=0.002252 ;;
  IngramSpark) thick=0.0025   ;;
  Lulu)        thick=0.0025   ;;
  *)           thick=0.0025   ;;
esac

# --- interior page count -> spine + full cover dimensions ---
pages=$(pdfinfo "$base" | awk '/^Pages:/{print $2}')
[ -n "$pages" ] || { echo "make-cover.sh: cannot read page count of $base" >&2; exit 1; }

bleed=0.125
spine=$(printf '%.4f' "$(echo "$pages * $thick" | bc -l)")
fullw=$(printf '%.4f' "$(echo "2*$trimw + $spine + 2*$bleed" | bc -l)")
fullh=$(printf '%.4f' "$(echo "$trimh + 2*$bleed" | bc -l)")

# --- render in a temp dir so the deliverable folder stays clean ---
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
texf="$tmp/cover.tex"
sed -e "s/@FULLW@/$fullw/g"  -e "s/@FULLH@/$fullh/g" \
    -e "s/@TRIMW@/$trimw/g"  -e "s/@TRIMH@/$trimh/g" \
    -e "s/@SPINE@/$spine/g"  -e "s/@BLEED@/$bleed/g" \
    -e "s/@PAGES@/$pages/g"  -e "s/@PUBLISHER@/$publisher/g" \
    -e "s/@COUNTRY@/$country/g" \
    -e "s|@TITLE@|$title_e|g" -e "s|@AUTHOR@|$author_e|g" \
    "$tpl" > "$texf"

latexmk -xelatex -interaction=nonstopmode -halt-on-error -cd "$texf" >/dev/null
coverpdf="$tmp/cover.pdf"

mkdir -p "$(dirname "$out")"
# KDP keeps RGB; IngramSpark/Lulu need PDF/X-1a CMYK.
if [ "$publisher" = "KDP" ]; then
  cp "$coverpdf" "$out"
else
  "$here/pdfx.sh" "$coverpdf" "$out" "$title cover" >/dev/null
fi

echo "make-cover.sh: $out  ($country, ${pages}pp, spine ${spine}in, ${fullw}x${fullh}in)"
