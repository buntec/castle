#!/usr/bin/env bash
# Build a release archive of castle for one target, as the release workflow
# (.github/workflows/release.yml) does:
#
#   scripts/release-build.sh <target> [out-dir]
#
# Writes <out-dir>/castle-<version>-<target>.tar.gz (castle, README, LICENSE)
# and its .sha256. Needs Rust with the target installed and Bun; musl targets
# need musl-gcc (Debian/Ubuntu: musl-tools).
set -euo pipefail

target=${1:?usage: release-build.sh <target> [out-dir]}
out=${2:-dist}
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name="castle-$version-$target"

case "$target" in
  *-linux-musl)
    # Build the C dependencies (SQLite, BLAKE3) against musl too. Rust links
    # musl targets statically. cc would look for <arch>-linux-musl-gcc,
    # which Debian and Ubuntu do not ship.
    export "CC_${target//-/_}=musl-gcc"
    ;;
esac

cargo build --release --locked --target "$target"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/$name"
cp "target/$target/release/castle" README.md LICENSE "$stage/$name/"

mkdir -p "$out"
tar -C "$stage" -czf "$out/$name.tar.gz" "$name"

if command -v sha256sum >/dev/null; then
  sum=(sha256sum)
else
  sum=(shasum -a 256)
fi
(cd "$out" && "${sum[@]}" "$name.tar.gz" > "$name.tar.gz.sha256")
cat "$out/$name.tar.gz.sha256"
