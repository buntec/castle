# Development tasks for castle. Run `just` to list them.

# Pass recipe arguments through as "$@" so paths with spaces survive.
set positional-arguments

# Dev runs use a repo-local index so they never touch ~/.local/share/castle.
dev_db := justfile_directory() / ".dev/index.sqlite"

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

# Run castle against the dev index, e.g. `just run find --mime image/`
run *args:
    CASTLE_DB='{{dev_db}}' cargo run --quiet -- "$@"

# Index paths into the dev index and print stats; add --rehash to re-extract unchanged files, e.g. `just try --rehash ~/Sync/Photos`
try +paths:
    CASTLE_DB='{{dev_db}}' cargo run --release --quiet -- index "$@"
    CASTLE_DB='{{dev_db}}' cargo run --release --quiet -- stats

# Delete the dev index
reset:
    rm -rf '{{justfile_directory()}}/.dev'

# Install the castle binary into ~/.cargo/bin
install:
    cargo install --path . --locked
