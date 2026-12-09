#!/usr/bin/env bash
# Writes the Tauri updater manifest (latest.json).
# Usage: make-latest-json.sh VERSION TARBALL_URL SIG_FILE [NOTES] > latest.json
# Both darwin keys point at the same universal tarball (proven in the Phase 0 spike).
# Set WIN_URL and WIN_SIG (the setup .exe's URL and .sig file) to add the
# Windows entry too. The Windows build is x64 only: ARM PCs run it under
# emulation, so `windows-x86_64` is the only Windows key.
set -euo pipefail
version="$1"; url="$2"; sig_file="$3"; notes="${4:-}"
win_url="${WIN_URL:-}"; win_sig=""
if [[ -n "$win_url" ]]; then
  test -n "${WIN_SIG:-}" || { echo "WIN_URL is set but WIN_SIG is not" >&2; exit 1; }
  win_sig="$(cat "$WIN_SIG")"
fi
jq -n \
  --arg v "$version" --arg url "$url" --arg sig "$(cat "$sig_file")" \
  --arg notes "$notes" --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg win_url "$win_url" --arg win_sig "$win_sig" \
  '{version: $v, notes: $notes, pub_date: $date,
    platforms: ({"darwin-aarch64": {signature: $sig, url: $url},
                 "darwin-x86_64":  {signature: $sig, url: $url}}
                + (if $win_url == "" then {}
                   else {"windows-x86_64": {signature: $win_sig, url: $win_url}} end))}'
