#!/usr/bin/env bash
# Fill in the Homebrew formula template for a release:
#
#   packaging/homebrew/render.sh <version> <SHA256SUMS> > castle.rb
#
# SHA256SUMS lists "<sha256>  castle-<version>-<target>.tar.gz" per line.
set -euo pipefail

version=${1:?usage: render.sh <version> <SHA256SUMS>}
sums=${2:?usage: render.sh <version> <SHA256SUMS>}
template="$(dirname "$0")/castle.rb"

die() { echo "render.sh: $*" >&2; exit 1; }
[[ "$version" =~ ^[0-9A-Za-z.+-]+$ ]] || die "bad version: $version"

args=(-e "s/@VERSION@/$version/g")
for target in aarch64-apple-darwin x86_64-apple-darwin \
  aarch64-unknown-linux-musl x86_64-unknown-linux-musl; do
  sha=$(awk -v f="castle-$version-$target.tar.gz" '$2 == f || $2 == "*" f { print $1 }' "$sums")
  [[ "$sha" =~ ^[0-9a-f]{64}$ ]] ||
    die "want one checksum for castle-$version-$target.tar.gz in $sums, got: ${sha:-none}"
  args+=(-e "s/@SHA256_$target@/$sha/")
done

# Drop the template note at the top.
formula=$(sed "${args[@]}" "$template" | sed '1,/^class /{/^#/d;}')
if grep -E '@[A-Za-z0-9_-]+@' <<<"$formula" >&2; then
  die "placeholders left in the formula (above)"
fi
printf '%s\n' "$formula"
