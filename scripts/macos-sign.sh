#!/usr/bin/env bash
# Sign and notarize a macOS castle binary, as the release build does
# (scripts/release-build.sh calls this for *-apple-darwin targets):
#
#   scripts/macos-sign.sh <castle-binary>
#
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
# None set: leaves the binary unsigned and says so. Some set: fails.
# MACOS_SIGN_IDENTITY=- instead signs ad hoc (no certificate, no
# notarization), to exercise this path locally.
#
# Prints nothing secret: no `set -x`, secrets only go to files in a private
# temporary directory and to `security`/`notarytool` arguments.
set -euo pipefail

bin=${1:?usage: macos-sign.sh <castle-binary>}
[ -f "$bin" ] || { echo "macos-sign: no such file: $bin" >&2; exit 1; }

say() { echo "macos-sign: $*"; }
notice() {
  if [ -n "${GITHUB_ACTIONS:-}" ]; then echo "::notice::$*"; else say "$*"; fi
}

if [ "${MACOS_SIGN_IDENTITY:-}" = - ]; then
  codesign --force --options runtime --sign - "$bin"
  say "signed $bin ad hoc (not notarized)"
  exit 0
fi

vars=(MACOS_CERTIFICATE MACOS_CERTIFICATE_PASSWORD APPLE_API_KEY APPLE_API_KEY_ID APPLE_API_ISSUER_ID)
set_vars=() missing=()
for v in "${vars[@]}"; do
  if [ -n "${!v:-}" ]; then set_vars+=("$v"); else missing+=("$v"); fi
done
if [ ${#set_vars[@]} -eq 0 ]; then
  notice "no signing secrets: $(basename "$bin") is left unsigned and not notarized"
  exit 0
fi
if [ ${#missing[@]} -gt 0 ]; then
  echo "macos-sign: signing is half configured; missing: ${missing[*]}" >&2
  exit 1
fi

tmp=$(mktemp -d)
chmod 700 "$tmp"
keychain="$tmp/signing.keychain-db"
old_keychains=()
while IFS= read -r k; do
  k=${k#"${k%%[![:space:]]*}"}; k=${k#\"}; k=${k%\"}
  [ -n "$k" ] && old_keychains+=("$k")
done < <(security list-keychains -d user)

cleanup() {
  if [ -f "$keychain" ]; then
    security list-keychains -d user -s ${old_keychains[@]+"${old_keychains[@]}"} || true
    security delete-keychain "$keychain" || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT

# A temporary keychain with a random password, holding only the certificate.
kc_pass=$(openssl rand -hex 24)
printf '%s' "$MACOS_CERTIFICATE" | base64 --decode > "$tmp/cert.p12"
security create-keychain -p "$kc_pass" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$kc_pass" "$keychain"
# macOS's own import, which also reads .p12 files with legacy (RC2/3DES)
# encryption that OpenSSL 3 opens only with -legacy.
if ! security import "$tmp/cert.p12" -k "$keychain" -f pkcs12 \
  -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign >/dev/null; then
  echo "macos-sign: cannot import MACOS_CERTIFICATE: not a base64 .p12, or" \
    "MACOS_CERTIFICATE_PASSWORD is wrong" >&2
  exit 1
fi
rm -f "$tmp/cert.p12"
# Apple's Developer ID intermediates (G2 since 2021, and the original), so
# the identity's chain is complete wherever this runs.
for ca in DeveloperIDG2CA DeveloperIDCA; do
  curl -fsSL --retry 3 -o "$tmp/$ca.cer" "https://www.apple.com/certificateauthority/$ca.cer"
  security import "$tmp/$ca.cer" -k "$keychain" >/dev/null 2>&1 || true
done
# Let codesign use the key without a prompt.
security set-key-partition-list -S apple-tool:,apple:,codesign: -s \
  -k "$kc_pass" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" ${old_keychains[@]+"${old_keychains[@]}"}

identity=$(security find-identity -v -p codesigning "$keychain" |
  awk '/"Developer ID Application: / { print $2; exit }')
if [ -z "$identity" ]; then
  echo "macos-sign: MACOS_CERTIFICATE holds no valid Developer ID Application identity" >&2
  exit 1
fi

# Hardened runtime and a secure timestamp: both required for notarization.
codesign --force --options runtime --timestamp \
  --keychain "$keychain" --sign "$identity" "$bin"
codesign --verify --strict --verbose=2 "$bin"
say "signed $(basename "$bin")"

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
  echo "macos-sign: notarization of $(basename "$bin") failed" >&2
  exit 1
fi
notice "signed and notarized $(basename "$bin")"
