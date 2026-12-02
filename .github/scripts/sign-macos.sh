#!/bin/bash
# Run on a fresh signing runner. The input is data from the build job.
set -euo pipefail
set +x
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
umask 077

fail() {
  printf '%s\n' "$1" >&2
  exit 1
}

submit_notary() {
  /usr/bin/xcrun notarytool submit "$1" --keychain-profile quorgi-notary \
    --keychain "$keychain" --wait --output-format json > "$work/notary-result.json"
  [[ "$(/usr/bin/plutil -extract status raw -o - "$work/notary-result.json")" == Accepted ]] || fail 'Apple did not accept the notarization submission.'
}

[[ $# == 2 && "$1" == /* && "$2" == /* ]] || fail 'Expected absolute input and output DMG paths.'
input=$1
output=$2
[[ -f "$input" && ! -L "$input" && ! -e "$output" && ! -L "$output" ]] || fail 'Input must be a regular DMG and output must not exist.'

SIGNING_CERTIFICATE=${SIGNING_CERTIFICATE:-}
SIGNING_PASSWORD=${SIGNING_PASSWORD:-}
SIGNING_IDENTITY=${SIGNING_IDENTITY:-}
NOTARY_KEY=${NOTARY_KEY:-}
NOTARY_KEY_ID=${NOTARY_KEY_ID:-}
NOTARY_ISSUER=${NOTARY_ISSUER:-}
export -n SIGNING_CERTIFICATE SIGNING_PASSWORD SIGNING_IDENTITY NOTARY_KEY NOTARY_KEY_ID NOTARY_ISSUER

if [[ -z "$SIGNING_CERTIFICATE" && -z "$SIGNING_PASSWORD" && -z "$SIGNING_IDENTITY" ]]; then
  [[ -z "$NOTARY_KEY$NOTARY_KEY_ID$NOTARY_ISSUER" ]] || fail 'Notarization requires signing credentials.'
  /bin/cp "$input" "$output"
  exit 0
fi
[[ -n "$SIGNING_CERTIFICATE" && -n "$SIGNING_PASSWORD" && -n "$SIGNING_IDENTITY" ]] || fail 'All three signing credentials are required.'
if [[ -n "$NOTARY_KEY$NOTARY_KEY_ID$NOTARY_ISSUER" ]]; then
  [[ -n "$NOTARY_KEY" && -n "$NOTARY_KEY_ID" && -n "$NOTARY_ISSUER" ]] || fail 'All three notarization credentials are required.'
fi

work=$(/usr/bin/mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/quorgi-sign.XXXXXX")
keychain="$work/signing.keychain-db"
mounted=false
complete=false
cleanup() {
  status=$?
  trap - EXIT
  if $mounted; then
    /usr/bin/hdiutil detach -force "$work/mount" >/dev/null 2>&1 || true
  fi
  /usr/bin/security delete-keychain "$keychain" >/dev/null 2>&1 || true
  /bin/rm -rf "$work"
  if ! $complete; then
    /bin/rm -f "$output"
  fi
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Inspect and copy the artifact before decoding credentials. Codesign writes
# into a private staging folder because signing mounted HFS images can fail.
/bin/mkdir "$work/mount"
/usr/bin/hdiutil attach "$input" -readonly -noautoopen -nobrowse -mountpoint "$work/mount" >/dev/null
mounted=true
source_app="$work/mount/Quorgi.app"
[[ -d "$source_app" && ! -L "$source_app" ]] || fail 'Expected Quorgi.app in the disk image.'
links=$(/usr/bin/find "$source_app" -type l -print -quit)
[[ -z "$links" ]] || fail 'Unexpected symbolic link in the app bundle.'
links=$(/usr/bin/find "$source_app" -type f -links +1 -print -quit)
[[ -z "$links" ]] || fail 'App bundles with hard links are unsupported.'
special_files=$(/usr/bin/find "$source_app" ! -type f ! -type d -print -quit)
[[ -z "$special_files" ]] || fail 'Unexpected file type in the app bundle.'
/bin/mkdir "$work/stage"
/usr/bin/ditto --noclone "$source_app" "$work/stage/Quorgi.app"
/bin/ln -s /Applications "$work/stage/Applications"
for metadata in .DS_Store .VolumeIcon.icns; do
  source_metadata="$work/mount/$metadata"
  if [[ -e "$source_metadata" || -L "$source_metadata" ]]; then
    [[ -f "$source_metadata" && ! -L "$source_metadata" ]] || fail 'Expected regular Finder metadata files.'
    /bin/cp "$source_metadata" "$work/stage/$metadata"
  fi
done
if [[ -f "$work/stage/.VolumeIcon.icns" ]]; then
  /usr/bin/xattr -wx com.apple.FinderInfo 0000000000000000040000000000000000000000000000000000000000000000 "$work/stage"
fi
/usr/bin/hdiutil detach "$work/mount" >/dev/null
mounted=false
app="$work/stage/Quorgi.app"
[[ -d "$app" && ! -L "$app" ]] || fail 'Expected Quorgi.app in the disk image.'
[[ -f "$app/Contents/MacOS/Quorgi" && -f "$app/Contents/Resources/bin/quorgi" ]] || fail 'Expected desktop and CLI executables in the app bundle.'
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist")" == Quorgi ]] || fail 'Unexpected app executable.'
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Contents/Info.plist")" == io.github.imyelo.quorgi ]] || fail 'Unexpected app identifier.'

keychain_password=$(/usr/bin/openssl rand -hex 32)
/usr/bin/security create-keychain -p "$keychain_password" "$keychain"
/usr/bin/security set-keychain-settings -lut 21600 "$keychain"
/usr/bin/security unlock-keychain -p "$keychain_password" "$keychain"
printf '%s' "$SIGNING_CERTIFICATE" | /usr/bin/base64 --decode > "$work/certificate.p12"
/usr/bin/security import "$work/certificate.p12" -k "$keychain" -P "$SIGNING_PASSWORD" -T /usr/bin/codesign >/dev/null
/usr/bin/security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$keychain_password" "$keychain" >/dev/null
/bin/rm -f "$work/certificate.p12"
unset SIGNING_CERTIFICATE SIGNING_PASSWORD

notarize=false
if [[ -n "$NOTARY_KEY" ]]; then
  printf '%s' "$NOTARY_KEY" | /usr/bin/base64 --decode > "$work/notary.p8"
  /usr/bin/xcrun notarytool store-credentials quorgi-notary --keychain "$keychain" \
    --key "$work/notary.p8" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" >/dev/null
  /bin/rm -f "$work/notary.p8"
  notarize=true
fi
unset NOTARY_KEY NOTARY_KEY_ID NOTARY_ISSUER

/usr/bin/codesign --force --sign "$SIGNING_IDENTITY" --keychain "$keychain" --options runtime --timestamp "$app/Contents/Resources/bin/quorgi"
/usr/bin/codesign --force --sign "$SIGNING_IDENTITY" --keychain "$keychain" --options runtime --timestamp "$app"
/usr/bin/codesign --verify --deep --strict "$app"
if $notarize; then
  /usr/bin/ditto -c -k --keepParent "$app" "$work/Quorgi.zip"
  submit_notary "$work/Quorgi.zip"
  /usr/bin/xcrun stapler staple "$app"
  /usr/bin/xcrun stapler validate "$app"
fi
if /usr/sbin/diskutil image create from -h >/dev/null 2>&1; then
  /usr/sbin/diskutil image create from --format RAW --volumeName Quorgi "$work/stage" "$work/writable.dmg" >/dev/null
elif ! /usr/bin/hdiutil create -volname Quorgi -srcfolder "$work/stage" -fs HFS+ -format UDRW -o "$work/writable.dmg" >/dev/null; then
  /usr/bin/hdiutil create -ov -volname Quorgi -srcfolder "$work/stage" -fs APFS -format UDRW -o "$work/writable.dmg" >/dev/null
fi
# diskutil can omit .DS_Store when importing a folder. Restore the explicit
# Finder metadata onto the writable image before producing the final DMG.
/usr/bin/hdiutil attach "$work/writable.dmg" -readwrite -noautoopen -nobrowse -mountpoint "$work/mount" >/dev/null
mounted=true
for metadata in .DS_Store .VolumeIcon.icns; do
  if [[ -f "$work/stage/$metadata" ]]; then
    /bin/cp "$work/stage/$metadata" "$work/mount/$metadata"
  fi
done
if [[ -f "$work/stage/.VolumeIcon.icns" ]]; then
  /usr/bin/xattr -wx com.apple.FinderInfo 0000000000000000040000000000000000000000000000000000000000000000 "$work/mount"
fi
/usr/bin/hdiutil detach "$work/mount" >/dev/null
mounted=false
if /usr/sbin/diskutil image create from -h >/dev/null 2>&1; then
  /usr/sbin/diskutil image create from --format UDZO "$work/writable.dmg" "$output" >/dev/null
else
  /usr/bin/hdiutil convert "$work/writable.dmg" -format UDZO -o "$output" >/dev/null
fi
/usr/bin/codesign --force --sign "$SIGNING_IDENTITY" --keychain "$keychain" --timestamp "$output"
/usr/bin/codesign --verify --strict "$output"
if $notarize; then
  submit_notary "$output"
  /usr/bin/xcrun stapler staple "$output"
  /usr/bin/xcrun stapler validate "$output"
fi
complete=true
