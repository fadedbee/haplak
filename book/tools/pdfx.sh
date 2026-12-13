#!/usr/bin/env bash
# Convert an RGB PDF into PDF/X-1a:2001 (CMYK) with Ghostscript.
# Usage: pdfx.sh <input.pdf> <output.pdf> [title]
#
# Used for IngramSpark / Lulu interiors and covers. KDP keeps the RGB PDF.
set -euo pipefail

in=$1
out=$2
title=${3:-Document}

# Locate a CMYK ICC profile (Ghostscript bundles default_cmyk.icc).
icc=$(find /usr/share/ghostscript -name 'default_cmyk.icc' 2>/dev/null | head -n1)
[ -n "$icc" ] || icc=$(find /usr/share/color/icc -iname '*cmyk*.icc' 2>/dev/null | head -n1)
if [ -z "$icc" ]; then
  echo "pdfx.sh: no CMYK ICC profile found (install ghostscript)" >&2
  exit 1
fi

# PDF/X definition: declares the GTS_PDFX output intent and embeds the profile.
defps=$(mktemp --suffix=.ps)
trap 'rm -f "$defps"' EXIT
cat > "$defps" <<EOF
%!
[ /Title ($title) /DOCINFO pdfmark
[ /_objdef {icc_PDFX} /type /stream /OBJ pdfmark
[ {icc_PDFX} << /N 4 >> /PUT pdfmark
[ {icc_PDFX} ($icc) (r) file /PUT pdfmark
[ /_objdef {OutputIntent_PDFX} /type /dict /OBJ pdfmark
[ {OutputIntent_PDFX} <<
    /Type /OutputIntent /S /GTS_PDFX
    /OutputCondition (Commercial CMYK)
    /OutputConditionIdentifier (Custom)
    /Info (CMYK)
    /DestOutputProfile {icc_PDFX}
  >> /PUT pdfmark
[ {Catalog} << /OutputIntents [ {OutputIntent_PDFX} ] >> /PUT pdfmark
EOF

# -dNOSAFER: allow the PostScript program to read the ICC profile file.
# Acceptable for a local, trusted build.
gs -dPDFX -dBATCH -dNOPAUSE -dNOOUTERSAVE -dNOSAFER \
   -sDEVICE=pdfwrite -dPDFSETTINGS=/prepress \
   -dCompatibilityLevel=1.3 \
   -sColorConversionStrategy=CMYK \
   -dProcessColorModel=/DeviceCMYK \
   -sOutputICCProfile="$icc" \
   -sOutputFile="$out" "$defps" "$in"

echo "pdfx.sh: wrote $out (PDF/X-1a, CMYK)"
