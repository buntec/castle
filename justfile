# Development tasks for castle. Run `just` to list them.

# Pass recipe arguments through as "$@" so paths with spaces survive.
set positional-arguments

# Dev runs use a repo-local store so they never touch ~/.local/share/castle.
# Ingesting copies files; on APFS/Btrfs/XFS the copies are clones and take no space.
dev_store := justfile_directory() / ".dev/store"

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

# Everything CI checks: lint and tests
ci: lint
    cargo test --locked

# Run castle against the dev store, e.g. `just run find --mime image/`
run *args:
    CASTLE_STORE='{{dev_store}}' cargo run --quiet -- "$@"

# Ingest paths into the dev store and print stats, e.g. `just try ~/Sync/Photos` (`--dry-run` to preview)
try +paths:
    CASTLE_STORE='{{dev_store}}' cargo run --release --quiet -- ingest "$@"
    @[ -d '{{dev_store}}' ] && CASTLE_STORE='{{dev_store}}' cargo run --release --quiet -- stats || true

# Delete the dev store
reset:
    rm -rf '{{justfile_directory()}}/.dev'

# Install the castle binary into ~/.cargo/bin
install:
    cargo install --path . --locked
