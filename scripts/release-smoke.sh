#!/usr/bin/env bash
# Check a castle binary as the release workflow does:
#
#   scripts/release-smoke.sh <castle-binary> [--link-only]
#
# Checks it links only system libraries (macOS) or nothing at all (Linux:
# static), then, unless --link-only, runs it against a temporary store:
# ingest, full-text find, verify, remove, and the embedded web UI.
set -euo pipefail

bin=${1:?usage: release-smoke.sh <castle-binary> [--link-only]}

case "$(uname -s)" in
  Darwin)
    # Every library but the binary itself must come with macOS.
    if otool -L "$bin" | tail -n +2 | grep -vE '^\s+(/usr/lib/|/System/Library/)'; then
      echo "release-smoke: $bin links libraries outside macOS (above)" >&2
      exit 1
    fi
    ;;
  Linux)
    if ! file "$bin" | grep -qE 'statically linked|static-pie linked'; then
      file "$bin" >&2
      echo "release-smoke: $bin is not statically linked" >&2
      exit 1
    fi
    ;;
esac
echo "linkage ok"
[ "${2:-}" = --link-only ] && exit 0

tmp=$(mktemp -d)
trap 'kill "${server:-}" 2>/dev/null || true; rm -rf "$tmp"' EXIT
export CASTLE_STORE="$tmp/store"
export CASTLE_CONFIG=/dev/null  # no config file of the user's applies
mkdir "$tmp/in"
echo "a made-up lease agreement" > "$tmp/in/note.txt"

"$bin" --version
"$bin" ingest "$tmp/in"
"$bin" find lease | grep -q note.txt
hash=$("$bin" find lease --hashes)
"$bin" verify --full
"$bin" remove --yes "$hash"
[ -z "$("$bin" find lease --hashes)" ]
"$bin" verify

# The web UI is embedded: the index page must be served.
port=18071
CASTLE_WEB_TOKEN=smoke "$bin" serve --no-open --port "$port" &
server=$!
for _ in $(seq 50); do
  if page=$(curl -sf -H "Host: localhost:$port" "http://127.0.0.1:$port/"); then
    break
  fi
  sleep 0.2
done
grep -q '<title>castle</title>' <<<"${page:-}"
echo "smoke test ok"
