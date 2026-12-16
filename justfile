# Development tasks for castle. Run `just` to list them.

# Pass recipe arguments through as "$@" so paths with spaces survive.
set positional-arguments

# Dev runs use a repo-local store so they never touch ~/.local/share/castle.
# Ingesting copies files; on APFS/Btrfs/XFS the copies are clones and take no space.
dev_store := justfile_directory() / ".dev/store"
# castle's data directory too: `serve --tailscale` keeps its login there.
dev_data := justfile_directory() / ".dev/data"

# List recipes
default:
    @just --list

# Build (debug)
build:
    cargo build

# Run the test suite
test *args:
    cargo test "$@"

# Format the code
fmt:
    cargo fmt

# Check formatting and lints, as CI does
lint:
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    @if command -v shellcheck >/dev/null; then shellcheck scripts/*.sh packaging/homebrew/render.sh; else echo "shellcheck not found: shell scripts not checked (CI checks them)"; fi

# Everything CI checks: lint, frontend, docs website, tests
ci: lint check-frontend docs-build
    cargo test --locked

# Run castle against the dev store, e.g. `just run find --mime image/`
run *args:
    CASTLE_STORE='{{dev_store}}' XDG_DATA_HOME='{{dev_data}}' cargo run --quiet -- "$@"

# Ingest paths into the dev store and print stats, e.g. `just try ~/Sync/Photos` (`--dry-run` to preview)
try +paths:
    CASTLE_STORE='{{dev_store}}' cargo run --release --quiet -- ingest "$@"
    @[ -d '{{dev_store}}' ] && CASTLE_STORE='{{dev_store}}' cargo run --release --quiet -- stats || true

# Serve the web UI for the dev store (release build)
serve *args:
    CASTLE_STORE='{{dev_store}}' XDG_DATA_HOME='{{dev_data}}' cargo run --release --quiet -- serve "$@"

# Fill a missing dev store with demo samples (about a minute on first run)
seed:
    @bun scripts/readme-video/seed.ts

# Develop the web UI with hot reload: the backend on :8072 for the dev store,
# Vite on http://localhost:5173 (signed in by the link it opens)
dev:
    #!/usr/bin/env sh
    trap 'exit 130' INT
    if ! bun scripts/readme-video/seed.ts; then
        bun scripts/readme-video/seed.ts --empty || exit 1
        echo 'Seeding failed. Starting empty. Use just try <dirs> to add files or just reset to retry seeding.' >&2
    fi
    CASTLE_STORE='{{dev_store}}' XDG_DATA_HOME='{{dev_data}}' CASTLE_WEB_TOKEN=dev cargo run --quiet -- serve --no-open --port 8072 &
    trap 'kill $! 2>/dev/null' EXIT INT TERM
    cd frontend && bunx vite --open '/#token=dev'

# Type-check and test the web UI, and check it against the Astryx conventions
check-frontend:
    cd frontend && bunx tsc && bun test && bunx astryx doctor --built .

# Scale test: time commands on a made-up corpus of N files (default 100000) in a temporary directory, e.g. `just scale 20000`
scale *args:
    scripts/scale.sh "$@"

# Serve the docs website (site/, rendered from docs/) with live reload
docs:
    cd site && bun install --frozen-lockfile && bun run dev --open

# Type-check and test the docs website, build it into site/dist, check its links and anchors
docs-build:
    cd site && bun install --frozen-lockfile && bun run check && bun run build

# Record the README's web UI demo from made-up files into target/readme-video.mp4 (Playwright, ffmpeg)
readme-video:
    cd scripts/readme-video && bun install --frozen-lockfile && bunx playwright install chromium && bun record.ts

# Regenerate the place names for `--near` from GeoNames (downloads them)
places:
    python3 scripts/places.py

# Regenerate the web UI's offline world map from Natural Earth (downloads it)
basemap:
    python3 scripts/basemap.py

# Delete the dev store
reset:
    rm -rf '{{justfile_directory()}}/.dev'

# Install the castle binary into ~/.cargo/bin
install:
    cargo install --path . --locked
