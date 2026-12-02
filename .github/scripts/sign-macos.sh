#!/bin/bash
# Import CI credentials into a disposable keychain on the signing runner.
set -euo pipefail
set +x
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
umask 077

fail() {
  printf '%s\n' "$1" >&2
  exit 1
}

[[ $# == 2 && "$1" == /* && "$2" == /* ]] || fail 'Expected absolute input and output DMG paths.'
input=$1
output=$2
[[ -f "$input" && ! -L "$input" && ! -e "$output" && ! -L "$output" ]] || fail 'Input must be a regular DMG and output must not exist.'

SIGNING_CERTIFICATE=${SIGNING_CERTIFICATE:-}
SIGNING_PASSWORD=${SIGNING_PASSWORD:-}
QUORGI_MACOS_SIGNING_IDENTITY=${QUORGI_MACOS_SIGNING_IDENTITY:-}
QUORGI_MACOS_NOTARY_PROFILE=${QUORGI_MACOS_NOTARY_PROFILE:-}
NOTARY_KEY=${NOTARY_KEY:-}
NOTARY_KEY_ID=${NOTARY_KEY_ID:-}
NOTARY_ISSUER=${NOTARY_ISSUER:-}
export -n SIGNING_CERTIFICATE SIGNING_PASSWORD QUORGI_MACOS_SIGNING_IDENTITY QUORGI_MACOS_NOTARY_PROFILE NOTARY_KEY NOTARY_KEY_ID NOTARY_ISSUER

if [[ -z "$SIGNING_CERTIFICATE" && -z "$SIGNING_PASSWORD" ]]; then
  [[ -z "$NOTARY_KEY$NOTARY_KEY_ID$NOTARY_ISSUER" ]] || fail 'Notarization requires signing credentials.'
  /bin/cp "$input" "$output"
  exit 0
fi
[[ -n "$SIGNING_CERTIFICATE" && -n "$SIGNING_PASSWORD" ]] || fail 'Both signing certificate and password are required.'
[[ "$QUORGI_MACOS_SIGNING_IDENTITY" =~ [^[:space:]] && "$QUORGI_MACOS_SIGNING_IDENTITY" != -* ]] || fail 'A Developer ID Application signing identity is required.'
if [[ -n "$NOTARY_KEY$NOTARY_KEY_ID$NOTARY_ISSUER" ]]; then
  [[ -n "$NOTARY_KEY" && -n "$NOTARY_KEY_ID" && -n "$NOTARY_ISSUER" ]] || fail 'All three notarization credentials are required.'
  [[ "$QUORGI_MACOS_NOTARY_PROFILE" =~ [^[:space:]] && "$QUORGI_MACOS_NOTARY_PROFILE" != -* ]] || fail 'A notarization profile is required.'
fi

work=$(/usr/bin/mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/quorgi-sign.XXXXXX")
keychain="$work/signing.keychain-db"
cleanup() {
  /usr/bin/security delete-keychain "$keychain" >/dev/null 2>&1 || true
  /bin/rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

keychain_password=$(/usr/bin/openssl rand -hex 32)
/usr/bin/security create-keychain -p "$keychain_password" "$keychain"
/usr/bin/security set-keychain-settings -lut 21600 "$keychain"
/usr/bin/security unlock-keychain -p "$keychain_password" "$keychain"
printf '%s' "$SIGNING_CERTIFICATE" | /usr/bin/base64 --decode > "$work/certificate.p12"
/usr/bin/security import "$work/certificate.p12" -k "$keychain" -P "$SIGNING_PASSWORD" -T /usr/bin/codesign >/dev/null
/usr/bin/security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$keychain_password" "$keychain" >/dev/null
/bin/rm -f "$work/certificate.p12"
unset SIGNING_CERTIFICATE SIGNING_PASSWORD

profile=""
if [[ -n "$NOTARY_KEY" ]]; then
  printf '%s' "$NOTARY_KEY" | /usr/bin/base64 --decode > "$work/notary.p8"
  /usr/bin/xcrun notarytool store-credentials "$QUORGI_MACOS_NOTARY_PROFILE" --keychain "$keychain" \
    --key "$work/notary.p8" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" >/dev/null
  /bin/rm -f "$work/notary.p8"
  profile=$QUORGI_MACOS_NOTARY_PROFILE
fi
unset NOTARY_KEY NOTARY_KEY_ID NOTARY_ISSUER

/bin/bash scripts/sign-macos.sh "$input" "$output" "$QUORGI_MACOS_SIGNING_IDENTITY" "$profile" "$keychain"
