#!/usr/bin/env bash
# Check a castle binary as the release workflow does:
#
#   scripts/release-smoke.sh <castle-binary> [--link-only] [--signed | --notarized]
#
# Checks it links only system libraries (macOS) or nothing at all (Linux:
# static), then, unless --link-only, runs it against a temporary store:
# ingest, full-text find, verify, remove, and the embedded web UI.
#
# On macOS, --signed checks the signature (strict) and the hardened
# runtime. --notarized also checks it is signed with a Developer ID and a
# secure timestamp, and that Apple has a notarization ticket for it (online).
# Both options test mounting, reading and unmounting the temporary store
# on macOS 27 or later. Earlier versions and --link-only skip the mount.
set -euo pipefail

usage="usage: release-smoke.sh <castle-binary> [--link-only] [--signed | --notarized]"
bin=${1:?$usage}
shift
link_only='' signed=''
for arg; do
  case "$arg" in
    --link-only) link_only=1 ;;
    --signed) signed=${signed:-signed} ;;
    --notarized) signed=notarized ;;
    *) echo "$usage" >&2; exit 2 ;;
  esac
done
if [ -n "$signed" ] && [ "$(uname -s)" != Darwin ]; then
  echo "release-smoke: --$signed needs macOS" >&2
  exit 2
fi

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

if [ -n "$signed" ]; then
  codesign --verify --strict --verbose=2 "$bin"
  info=$(codesign --display --verbose=4 "$bin" 2>&1)
  if ! grep -qE '^CodeDirectory .*flags=.*\(.*runtime.*\)' <<<"$info"; then
    echo "$info" >&2
    echo "release-smoke: $bin lacks the hardened runtime" >&2
    exit 1
  fi
  if [ "$signed" = notarized ]; then
    if ! grep -q '^Authority=Developer ID Application: ' <<<"$info" ||
      ! grep -q '^Timestamp=' <<<"$info"; then
      echo "$info" >&2
      echo "release-smoke: $bin is not signed with a Developer ID and a secure timestamp" >&2
      exit 1
    fi
    # A bare binary has no stapled ticket: look it up with Apple, as
    # Gatekeeper does on first run. Retried: a new ticket can take a moment.
    for try in 1 2 3 4 5 6; do
      if codesign --verify --strict --check-notarization -R=notarized "$bin"; then
        break
      fi
      if [ "$try" = 6 ]; then
        echo "release-smoke: Apple has no notarization ticket for $bin" >&2
        exit 1
      fi
      sleep 10
    done
    # Gatekeeper's verdict, for the log: hosted runners may have it disabled.
    spctl --status || true
    spctl --assess --type install --verbose=2 "$bin" || true
  fi
  echo "signature ok ($signed)"
fi
[ -n "$link_only" ] && exit 0

tmp=$(mktemp -d)
cleanup() {
  if [ -n "${mount_pid:-}" ]; then
    kill "$mount_pid" 2>/dev/null || true
    wait "$mount_pid" || true
  fi
  kill "${server:-}" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT
export CASTLE_STORE="$tmp/store"
export CASTLE_CONFIG=/dev/null  # no config file of the user's applies
mkdir "$tmp/in"
echo "a made-up lease agreement" > "$tmp/in/note.txt"

"$bin" --version
"$bin" ingest --device smoke --root-path "$tmp/in" "$tmp/in"
"$bin" find lease | grep -q note.txt
hash=$("$bin" find lease --hashes)
"$bin" verify --full
if [ -n "$signed" ]; then
  version=$(sw_vers -productVersion)
  if [ "${version%%.*}" -ge 27 ]; then
    mkdir "$tmp/mnt"
    "$bin" mount "$tmp/mnt" &
    mount_pid=$!
    for _ in $(seq 100); do
      if [ -f "$tmp/mnt/smoke/note.txt" ]; then break; fi
      kill -0 "$mount_pid"
      sleep 0.1
    done
    cmp "$tmp/in/note.txt" "$tmp/mnt/smoke/note.txt"
    kill "$mount_pid"
    wait "$mount_pid"
    mount_pid=''
    [ ! -e "$tmp/mnt/smoke" ]
    echo "signed mount ok"
  else
    echo "skipping signed mount on macOS $version (requires macOS 27 or later)"
  fi
fi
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
