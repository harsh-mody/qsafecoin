#!/usr/bin/env bash
# Rebuild docs/whitepaper.pdf from docs/whitepaper.html using headless Chrome/Chromium.
# Usage: scripts/build-whitepaper.sh   (set CHROME=/path/to/chrome to override auto-detection)
set -euo pipefail
cd "$(dirname "$0")/.."
CHROME="${CHROME:-}"
if [ -z "$CHROME" ]; then
  for c in "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" google-chrome google-chrome-stable chromium chromium-browser chrome; do
    if command -v "$c" >/dev/null 2>&1 || [ -x "$c" ]; then CHROME="$c"; break; fi
  done
fi
[ -n "$CHROME" ] || { echo "Chrome/Chromium not found; set CHROME=/path/to/chrome" >&2; exit 1; }
"$CHROME" --headless=new --disable-gpu --no-sandbox --no-pdf-header-footer \
  --print-to-pdf="$PWD/docs/whitepaper.pdf" "file://$PWD/docs/whitepaper.html" >/dev/null 2>&1
echo "wrote docs/whitepaper.pdf ($(du -h docs/whitepaper.pdf | cut -f1))"
