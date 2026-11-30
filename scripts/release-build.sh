#!/usr/bin/env bash
# Build a release archive of castle for one target, as the release workflow
# (.github/workflows/release.yml) does:
#
#   scripts/release-build.sh <target> [out-dir]
#
# Writes <out-dir>/castle-<version>-<target>.tar.gz (castle, README, LICENSE)
# and its .sha256. macOS binaries are signed and notarized first when the
# signing secrets are set (scripts/macos-sign.sh), so the checksums are of
# the signed binaries. Needs Rust with the target installed and Bun; musl targets
# need musl-gcc (Debian/Ubuntu: musl-tools).
set -euo pipefail

target=${1:?usage: release-build.sh <target> [out-dir]}
out=${2:-dist}
# A relative out-dir is relative to where this runs, not to the repository.
case "$out" in /*) ;; *) out="$PWD/$out" ;; esac
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name="castle-$version-$target"

case "$target" in
  *-linux-musl)
    # Build the C dependencies (SQLite, BLAKE3) against musl too. Rust links
    # musl targets statically. cc would look for <arch>-linux-musl-gcc,
    # which Debian and Ubuntu do not ship; a CC_<target> set already wins.
    cc_var="CC_${target//-/_}"
    if [ -z "${!cc_var:-}" ] && command -v musl-gcc >/dev/null; then
      export "$cc_var=musl-gcc"
    fi
    ;;
esac

cargo build --release --locked --target "$target"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/$name"
cp "${CARGO_TARGET_DIR:-target}/$target/release/castle" README.md LICENSE "$stage/$name/"
case "$target" in
  *-apple-darwin) scripts/macos-sign.sh "$stage/$name/castle" ;;
esac

mkdir -p "$out"
# No macOS extended attributes (._* files) in the archive.
COPYFILE_DISABLE=1 tar -C "$stage" -czf "$out/$name.tar.gz" "$name"

if command -v sha256sum >/dev/null; then
  sum=(sha256sum)
else
  sum=(shasum -a 256)
fi
(cd "$out" && "${sum[@]}" "$name.tar.gz" > "$name.tar.gz.sha256")
cat "$out/$name.tar.gz.sha256"
