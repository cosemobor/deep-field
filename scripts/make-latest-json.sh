#!/usr/bin/env bash
# Writes the Tauri updater manifest (latest.json) for a universal macOS build.
# Usage: make-latest-json.sh VERSION TARBALL_URL SIG_FILE [NOTES] > latest.json
# Both darwin keys point at the same universal tarball (proven in the Phase 0 spike).
set -euo pipefail
version="$1"; url="$2"; sig_file="$3"; notes="${4:-}"
jq -n \
  --arg v "$version" --arg url "$url" --arg sig "$(cat "$sig_file")" \
  --arg notes "$notes" --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  '{version: $v, notes: $notes, pub_date: $date,
    platforms: {"darwin-aarch64": {signature: $sig, url: $url},
                "darwin-x86_64":  {signature: $sig, url: $url}}}'
