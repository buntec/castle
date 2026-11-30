#!/usr/bin/env bash
# Sign and notarize the castle binary in a macOS release archive, as the
# release workflow's sign job does:
#
#   scripts/macos-sign.sh <castle-<version>-<target>.tar.gz>
#
# Rewrites the archive with the signed binary and writes its .sha256 anew.
# Configured by the environment (in the release workflow: repository secrets;
# see docs/install.md):
#
#   MACOS_CERTIFICATE           Developer ID Application certificate and key,
#                               a .p12 file, base64-encoded
#   MACOS_CERTIFICATE_PASSWORD  the .p12's password
#   APPLE_API_KEY               App Store Connect API key (.p8 contents)
#   APPLE_API_KEY_ID            its key ID
#   APPLE_API_ISSUER_ID         its issuer ID
#
# None set: leaves the archive alone and says so. Some set: fails.
# MACOS_SIGN_IDENTITY=- instead signs ad hoc (no certificate, no
# notarization), to exercise this path; any other value is an error.
#
# Prints nothing secret: no `set -x`, secrets only go to files in a private
# temporary directory and to `security`/`notarytool` arguments. Arguments
# are visible to other processes on the machine (`ps`): run this on a
# single-user machine, as GitHub's hosted runners are.
set -euo pipefail
umask 077

archive=${1:?usage: macos-sign.sh <castle-<version>-<target>.tar.gz>}
[ -f "$archive" ] || { echo "macos-sign: no such file: $archive" >&2; exit 1; }
name=$(basename "$archive" .tar.gz)

say() { echo "macos-sign: $*"; }
notice() {
  if [ -n "${GITHUB_ACTIONS:-}" ]; then echo "::notice::$*"; else say "$*"; fi
}
die() { echo "macos-sign: $*" >&2; exit 1; }

case "${MACOS_SIGN_IDENTITY:-}" in
  -) mode=adhoc ;;
  '')
    vars=(MACOS_CERTIFICATE MACOS_CERTIFICATE_PASSWORD APPLE_API_KEY APPLE_API_KEY_ID APPLE_API_ISSUER_ID)
    set_vars=() missing=()
    for v in "${vars[@]}"; do
      if [ -n "${!v:-}" ]; then set_vars+=("$v"); else missing+=("$v"); fi
    done
    if [ ${#set_vars[@]} -eq 0 ]; then
      notice "no signing secrets: $name is left unsigned and not notarized"
      exit 0
    fi
    [ ${#missing[@]} -eq 0 ] || die "signing is half configured; missing: ${missing[*]}"
    mode=developer-id
    ;;
  *) die "MACOS_SIGN_IDENTITY must be - (ad hoc) or unset (Developer ID from the secrets)" ;;
esac

tmp=$(mktemp -d)
keychain="$tmp/signing.keychain-db"
old_keychains=()
cleanup() {
  if [ -f "$keychain" ]; then
    security list-keychains -d user -s ${old_keychains[@]+"${old_keychains[@]}"} || true
    security delete-keychain "$keychain" || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT

mkdir "$tmp/x"
tar -C "$tmp/x" -xpzf "$archive"   # -p: modes as archived, not umask 077
bin="$tmp/x/$name/castle"
[ -f "$bin" ] || die "$archive has no $name/castle"

if [ "$mode" = adhoc ]; then
  codesign --force --options runtime --sign - "$bin"
  say "signed $name ad hoc (not notarized)"
else
  while IFS= read -r k; do
    k=${k#"${k%%[![:space:]]*}"}; k=${k#\"}; k=${k%\"}
    [ -n "$k" ] && old_keychains+=("$k")
  done < <(security list-keychains -d user)
  # Restored afterwards: an empty list would leave the user with no keychains.
  [ ${#old_keychains[@]} -gt 0 ] || die "cannot read the user's keychain search list"

  # A temporary keychain with a random password, holding only the certificate.
  kc_pass=$(openssl rand -hex 24)
  # Whitespace (line wrapping, CRLF) is not part of the base64.
  printf '%s' "$MACOS_CERTIFICATE" | tr -d '[:space:]' | base64 --decode > "$tmp/cert.p12" ||
    die "cannot import MACOS_CERTIFICATE: not valid base64"
  security create-keychain -p "$kc_pass" "$keychain"
  security set-keychain-settings -lut 3600 "$keychain"
  security unlock-keychain -p "$kc_pass" "$keychain"
  # macOS's own import, which also reads .p12 files with legacy (RC2/3DES)
  # encryption that OpenSSL 3 opens only with -legacy.
  security import "$tmp/cert.p12" -k "$keychain" -f pkcs12 \
    -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign >/dev/null ||
    die "cannot import MACOS_CERTIFICATE: not a .p12, or MACOS_CERTIFICATE_PASSWORD is wrong"
  rm -f "$tmp/cert.p12"
  # Apple's Developer ID intermediates (G2 since 2021, and the original), so
  # the identity's chain is complete wherever this runs.
  for ca in DeveloperIDG2CA DeveloperIDCA; do
    curl -fsSL --retry 3 --connect-timeout 15 --max-time 60 \
      -o "$tmp/$ca.cer" "https://www.apple.com/certificateauthority/$ca.cer"
    security import "$tmp/$ca.cer" -k "$keychain" >/dev/null 2>&1 || true
  done
  # Let codesign use the key without a prompt.
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s \
    -k "$kc_pass" "$keychain" >/dev/null
  security list-keychains -d user -s "$keychain" ${old_keychains[@]+"${old_keychains[@]}"}

  identity=$(security find-identity -v -p codesigning "$keychain" |
    awk '/"Developer ID Application: / { print $2; exit }')
  if [ -z "$identity" ]; then
    # Without -v: also the invalid identities, with the reason (expired...).
    security find-identity -p codesigning "$keychain" >&2 || true
    die "MACOS_CERTIFICATE holds no valid Developer ID Application identity (above)"
  fi

  # Hardened runtime and a secure timestamp: both required for notarization.
  codesign --force --options runtime --timestamp \
    --keychain "$keychain" --sign "$identity" "$bin"
  codesign --verify --strict --verbose=2 "$bin"
  say "signed $name"

  # Notarize. A bare binary cannot be stapled: Gatekeeper looks the ticket up
  # online when the binary first runs.
  printf '%s\n' "$APPLE_API_KEY" > "$tmp/key.p8"
  ditto -c -k "$bin" "$tmp/castle.zip"
  auth=(--key "$tmp/key.p8" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID")
  xcrun notarytool submit "$tmp/castle.zip" "${auth[@]}" \
    --wait --timeout 30m --output-format json > "$tmp/submit.json" || true
  id=$(plutil -extract id raw -o - "$tmp/submit.json" 2>/dev/null || true)
  status=$(plutil -extract status raw -o - "$tmp/submit.json" 2>/dev/null || true)
  say "notarization ${id:-(no submission id)}: ${status:-failed}"
  if [ "$status" != Accepted ]; then
    cat "$tmp/submit.json" >&2 || true
    if [ -n "$id" ]; then
      xcrun notarytool log "$id" "${auth[@]}" >&2 || true
    fi
    die "notarization of $name failed"
  fi
fi

# The archive again, as scripts/release-build.sh makes it, and its checksum.
umask 022
COPYFILE_DISABLE=1 tar -C "$tmp/x" -czf "$tmp/new.tar.gz" "$name"
mv "$tmp/new.tar.gz" "$archive"
(cd "$(dirname "$archive")" && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256")
if [ "$mode" = adhoc ]; then
  say "rewrote $name.tar.gz"
else
  notice "signed and notarized $name"
fi
