#!/usr/bin/env bash
# Scale test: build a made-up corpus of N files (examples/synth_corpus.rs),
# then time castle's commands and web API on it, with their peak memory.
# Writes nothing outside DIR; never touches a real store.
#
#   scripts/scale.sh [N] [DIR]      (or `just scale N`)
#
# N defaults to 100000. DIR defaults to a new temporary directory, deleted at
# the end unless KEEP=1; a DIR given is never deleted. It must be empty or
# one from an earlier run (it has a .castle-scale marker), which is reused:
#   - its corpus (DIR/src) is not generated again;
#   - its store (DIR/store) is deleted and ingested again, unless
#     REUSE_STORE=1, which skips the ingests and measures everything else.
# CASTLE_BIN=path/to/castle measures another build (say, one of main).
# STEP_TIMEOUT (seconds, default 3600) bounds each step; a step that runs
# longer fails the run.
# Disk use is about 10 KB per file (100k files: 1 GB; 500k: 5 GB). The run
# refuses to start if that exceeds MAX_GB (default 20) or half the free space.
#
# Prints a Markdown table: step, wall time, CPU (user + system time as a
# share of one core), peak resident memory.
set -euo pipefail

N=${1:-100000}
DIR=${2:-}
STEP_TIMEOUT=${STEP_TIMEOUT:-3600}
# Before any directory is made: no cleanup runs yet.
if [ ! -x /usr/bin/time ]; then
    echo "needs /usr/bin/time (on Linux, GNU time)" >&2
    exit 2
fi
TEMP_DIR=0
if [ -z "$DIR" ]; then
    DIR=$(mktemp -d "${TMPDIR:-/tmp}/castle-scale.XXXXXX")
    TEMP_DIR=1
elif [ -e "$DIR" ] && [ ! -e "$DIR/.castle-scale" ] && [ -n "$(ls -A "$DIR")" ]; then
    echo "$DIR is neither empty nor from an earlier run (no .castle-scale)" >&2
    exit 2
fi
mkdir -p "$DIR"
touch "$DIR/.castle-scale"
# Absolute paths: the script runs from the repository. Physical ones (`-P`),
# as castle stores them: on macOS, /tmp is /private/tmp.
DIR=$(cd "$DIR" && pwd -P)
case ${CASTLE_BIN:-/} in /*) ;; *) CASTLE_BIN=$PWD/$CASTLE_BIN ;; esac
# Built-in defaults, whatever the user's config file says (OCR on ingest,
# say): an empty one of the run's own.
: >"$DIR/config.toml"
export CASTLE_CONFIG=$DIR/config.toml

# The web server, while it runs: /usr/bin/time's pid and castle's.
TIME_PID=
SERVER=
stop_server() {
    if [ -n "$SERVER" ]; then
        # castle, not /usr/bin/time: time ignores SIGINT while it waits.
        kill -INT "$SERVER" 2>/dev/null || true
        for _ in $(seq 50); do
            kill -0 "$SERVER" 2>/dev/null || break
            sleep 0.1
        done
        kill -KILL "$SERVER" 2>/dev/null || true
    fi
    if [ -n "$TIME_PID" ]; then
        # Whatever else it started, should castle not have been found.
        pkill -KILL -P "$TIME_PID" 2>/dev/null || true
        wait "$TIME_PID" 2>/dev/null || true
    fi
    SERVER=
    TIME_PID=
}
cleanup() {
    stop_server
    if [ "$TEMP_DIR" = 1 ] && [ "${KEEP:-0}" != 1 ]; then rm -rf "$DIR"; fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM

cd "$(dirname "$0")/.."
cargo build --release --quiet --example synth_corpus
if [ -z "${CASTLE_BIN:-}" ]; then
    cargo build --release --quiet
fi
BIN=${CASTLE_BIN:-$PWD/target/release/castle}
[ -x "$BIN" ] || { echo "$BIN is not a program" >&2; exit 2; }
SRC=$DIR/src
STORE=$DIR/store
LOG=$DIR/scale.log
TIMES=$DIR/time.out

# Run a command with a time limit: alarm() survives exec, so SIGALRM ends the
# command itself (not just a wrapper) after STEP_TIMEOUT seconds.
# LIMIT is the same as a command prefix, for /usr/bin/time to run.
# shellcheck disable=SC2016 # Perl code, expanded by Perl.
LIMIT=(perl -e 'alarm shift; exec @ARGV or die "exec $ARGV[0]: $!"' "$STEP_TIMEOUT")
limited() { "${LIMIT[@]}" "$@"; }
castle() { limited "$BIN" --store "$STORE" "$@"; }

# Wall seconds and peak RSS of a command, from /usr/bin/time.
timed() {
    if [ "$(uname)" = Darwin ]; then
        /usr/bin/time -l -p -o "$TIMES" "$@"
    else
        /usr/bin/time -f 'real %e\nuser %U\nsys %S\n%M maximum resident set size' -o "$TIMES" "$@"
    fi
}
wall() { awk '/^real/ {print $2}' "$TIMES"; }
# CPU time (user + system) as a share of one core: 100% is one core busy.
cpu() {
    awk '/^real/ {r = $2} /^user/ {u = $2} /^sys/ {s = $2}
         END {if (r > 0) printf "%d%%", 100 * (u + s) / r}' "$TIMES"
}
peak_mib() {
    local rss
    rss=$(awk '/maximum resident set size/ {print $1}' "$TIMES")
    # macOS reports bytes, GNU time KiB.
    if [ "$(uname)" = Darwin ]; then
        echo $((rss / 1048576))
    else
        echo $((rss / 1024))
    fi
}
row() { printf '| %-34s | %8s | %6s | %8s |\n' "$1" "$2" "$3" "$4"; }
fail() {
    echo "failed: $1 (log: $LOG)" >&2
    tail -5 "$LOG" >&2
    exit 1
}
# measure LABEL ARGS...: time `castle ARGS...`.
measure() {
    local label=$1
    shift
    timed "${LIMIT[@]}" "$BIN" --store "$STORE" "$@" \
        >>"$LOG" 2>&1 </dev/null || fail "$label"
    row "$label" "$(wall)" "$(cpu)" "$(peak_mib)"
}

# A reused corpus may be of another N (or cut short): report what it holds.
if [ -d "$SRC" ]; then
    N=$(find "$SRC" -type f | wc -l | tr -d ' ')
fi
need_mb=$((N / 100))
free_mb=$(($(df -Pk "$DIR" | awk 'NR == 2 {print $4}') / 1024))
echo "this run needs about $need_mb MB in $DIR ($free_mb MB free)" >&2
if [ "$need_mb" -gt $((${MAX_GB:-20} * 1024)) ] || [ "$need_mb" -gt $((free_mb / 2)) ]; then
    echo "too much: raise MAX_GB, free some space or pick a smaller N" >&2
    exit 2
fi

if [ -d "$SRC" ]; then
    echo "reusing the corpus in $SRC ($(du -sh "$SRC" | cut -f1))" >&2
else
    echo "generating $N files in $SRC" >&2
    gen_start=$(date +%s)
    limited target/release/examples/synth_corpus "$SRC" "$N" >&2
    echo "generated in $(($(date +%s) - gen_start)) s; corpus $(du -sh "$SRC" | cut -f1)" >&2
fi

echo
echo "castle $("$BIN" --version | cut -d' ' -f2) ($(basename "$BIN"), tree $(git describe --always --dirty)), N = $N, $(uname -sm)"
echo
row step "wall s" CPU "peak MiB"
row ---------------------------------- -------: -----: -------:
if [ "${REUSE_STORE:-0}" = 1 ] && [ -d "$STORE" ]; then
    echo "reusing the store in $STORE: no ingests" >&2
else
    rm -rf "$STORE"
    measure "ingest" ingest --device bench "$SRC"
    measure "ingest again (all unchanged)" ingest --device bench "$SRC"
fi

# Tags: up to 10 000 photos get one through the CLI, a few hundred texts another.
castle find --kind image --limit 10000 --hashes >"$DIR/photos.txt" 2>>"$LOG"
castle find --kind text --limit 300 --hashes >"$DIR/texts.txt" 2>>"$LOG"
# A reused store has them already: untag first, so the timed step writes.
castle untag trip - <"$DIR/photos.txt" >>"$LOG" 2>&1 || fail "untag"
timed "${LIMIT[@]}" "$BIN" --store "$STORE" tag trip - \
    <"$DIR/photos.txt" >>"$LOG" 2>&1 || fail "tag"
row "tag 10k files (CLI, stdin)" "$(wall)" "$(cpu)" "$(peak_mib)"
if [ -s "$DIR/texts.txt" ]; then
    castle tag paperwork - <"$DIR/texts.txt" >>"$LOG" 2>&1 || fail "tag paperwork"
fi

measure "reindex" reindex
measure "verify" verify
measure "verify --full" verify --full
measure "find invoice (full text)" find invoice --limit 50
measure "find zephyrine (rare word)" find zephyrine --limit 50
measure "find --after 2010 --before 2011" find --after 2010 --before 2011 --limit 50
measure "find --near Paris" find --near Paris --limit 50
measure "find --near Paris, all" find --near Paris --hashes
measure "find --tag trip" find --tag trip --limit 50
measure "find --tag trip, all" find --tag trip --hashes
measure "find --path 0042" find --path /0042/ --limit 50
measure "find --sort name" find --sort name --limit 50
measure "find (no filter)" find --limit 50
measure "show (with similar photos)" show "$(head -1 "$DIR/photos.txt")"
measure "stats" stats
measure "dups" dups
measure "dups --similar" dups --similar

# Web API: what the search page, the map, a file's details and bulk tagging
# ask for. Started without the time limit: it is stopped below, or by the
# cleanup if anything fails.
PORT=$((20000 + RANDOM % 20000))
# /usr/bin/time itself in the background (not the `timed` function, which
# would add a subshell), so that castle is its child.
if [ "$(uname)" = Darwin ]; then
    CASTLE_WEB_TOKEN=scale /usr/bin/time -l -p -o "$TIMES" \
        "$BIN" --store "$STORE" serve --no-open --port "$PORT" >>"$LOG" 2>&1 </dev/null &
else
    CASTLE_WEB_TOKEN=scale /usr/bin/time -f 'real %e\nuser %U\nsys %S\n%M maximum resident set size' -o "$TIMES" \
        "$BIN" --store "$STORE" serve --no-open --port "$PORT" >>"$LOG" 2>&1 </dev/null &
fi
TIME_PID=$!
for _ in $(seq 100); do
    SERVER=$(pgrep -P "$TIME_PID" -f "serve --no-open" || true)
    [ -n "$SERVER" ] && break
    sleep 0.1
done
[ -n "$SERVER" ] || fail "starting serve"
JAR=$DIR/cookies
URL=http://127.0.0.1:$PORT/api
ready=
for _ in $(seq 100); do
    if curl -s -f --max-time 5 -o /dev/null -c "$JAR" -H 'Content-Type: application/json' \
        -d '{"token":"scale"}' "$URL/session"; then
        ready=1
        break
    fi
    sleep 0.1
done
[ -n "$ready" ] || fail "signing in to serve on port $PORT"
api() {
    local label=$1
    shift
    local t
    t=$(curl -s -f --max-time "$STEP_TIMEOUT" -o "$DIR/reply.json" -w '%{time_total}' \
        -b "$JAR" "$@") || {
        cat "$DIR/reply.json" >>"$LOG" 2>/dev/null || true
        fail "$label"
    }
    row "$label" "$t" "" ""
}
api "GET /api/find (first page)" "$URL/find?sort=taken&order=asc&limit=200"
api "GET /api/find text=invoice" "$URL/find?text=invoice&sort=taken&order=asc&limit=200"
api "GET /api/find located (map, 10k)" "$URL/find?located=true&sort=taken&order=asc&limit=10000"
api "GET /api/timeline (by month)" "$URL/timeline?unit=month"
api "GET /api/find tags=trip" "$URL/find?tags=trip&sort=taken&order=asc&limit=200"
api "GET /api/blobs/HASH (details)" "$URL/blobs/$(head -1 "$DIR/photos.txt")"
# The Folders view: the devices, a device's top, the corpus's folders (each
# reads every path under it), one folder of files (the first, which every N
# has), and a filtered listing. Each must list something: a path that does
# not match the store's would time an empty reply.
hex() { printf '%s' "$1" | od -An -tx1 | tr -d ' \n'; }
folders() {
    api "$@"
    grep -q '"\(devices\|folders\|files\)":\[{' "$DIR/reply.json" || fail "$1: lists nothing"
}
folders "GET /api/folders (devices)" "$URL/folders"
folders "GET /api/folders (a device's top)" "$URL/folders?device=bench"
folders "GET /api/folders (corpus folder, all paths)" "$URL/folders?device=bench&dir=$(hex "$SRC/")"
folders "GET /api/folders (one folder of files)" "$URL/folders?device=bench&dir=$(hex "$SRC/photos/0000/")"
folders "GET /api/folders text=invoice" "$URL/folders?device=bench&dir=$(hex "$SRC/")&text=invoice"
# Selections in the Folders view: a whole device counted (as the toolbar does
# while rows are ticked), and one folder's files fetched (as an action does).
selection() {
    api "$1" -H 'Content-Type: application/json' -d "$2" "$URL/folders/selection"
    grep -q '"files":[1-9]' "$DIR/reply.json" || fail "$1: selects nothing"
}
selection "POST /api/folders/selection (a device, counted)" \
    '{"marks":[{"device":"bench","path":"","include":true}],"summary":true}'
selection "POST /api/folders/selection (one folder, its files)" \
    "{\"marks\":[{\"device\":\"bench\",\"path\":\"$(hex "$SRC/photos/0000/")\",\"include\":true}]}"
api "GET /api/stats" "$URL/stats"
api "GET /api/tags" "$URL/tags"
hashes=$(head -10000 "$DIR/photos.txt" | awk 'BEGIN {ORS=""} {printf "%s\"%s\"", (NR > 1 ? "," : ""), $0}')
echo "{\"hashes\":[$hashes],\"add_tags\":[\"album\"]}" >"$DIR/batch.json"
api "POST /api/batch tag 10k" -H 'Content-Type: application/json' \
    --data-binary @"$DIR/batch.json" "$URL/batch"
echo "{\"hashes\":[$hashes],\"remove_tags\":[\"album\"]}" >"$DIR/batch.json"
api "POST /api/batch untag 10k" -H 'Content-Type: application/json' \
    --data-binary @"$DIR/batch.json" "$URL/batch"
stop_server
row "serve (whole session)" "" "" "$(peak_mib)"

echo
echo "corpus $(du -sh "$SRC" | cut -f1), store $(du -sh "$STORE" | cut -f1)" \
    "(index $(du -h "$STORE/index.sqlite" | cut -f1))"
