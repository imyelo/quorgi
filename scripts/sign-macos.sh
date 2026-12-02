#!/bin/bash
# Sign an existing Quorgi DMG with a local or explicitly selected keychain.
set -euo pipefail
set +x
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
umask 077

fail() {
  printf '%s\n' "$1" >&2
  exit 1
}

[[ $# -ge 3 && $# -le 5 ]] || fail 'Usage: sign-macos.sh INPUT OUTPUT IDENTITY [NOTARY_PROFILE [KEYCHAIN]]'
[[ -n "$3" ]] || fail 'A signing identity is required.'
input_directory=$(cd -- "$(/usr/bin/dirname -- "$1")" && pwd -P)
input="$input_directory/$(/usr/bin/basename -- "$1")"
output_directory=$(cd -- "$(/usr/bin/dirname -- "$2")" && pwd -P)
output="$output_directory/$(/usr/bin/basename -- "$2")"
identity=$3
notary_profile=${4:-}
keychain=${5:-}
[[ -f "$input" && ! -L "$input" ]] || fail 'Input must be a regular DMG.'
[[ ! -e "$output" && ! -L "$output" ]] || fail 'Output must not exist.'
[[ "$identity" != - || -z "$notary_profile" ]] || fail 'Notarization requires a Developer ID signing identity.'

work=$(/usr/bin/mktemp -d "$output_directory/.quorgi-sign.XXXXXX")
final="$work/final.dmg"
mounted=false
cleanup() {
  status=$?
  trap - EXIT
  if $mounted; then
    /usr/bin/hdiutil detach -force "$work/mount" >/dev/null 2>&1 || true
  fi
  /bin/rm -rf "$work" || true
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

sign_code() {
  local path=$1
  local kind=$2
  local args=(--force --sign "$identity")
  if [[ -n "$keychain" ]]; then
    args+=(--keychain "$keychain")
  fi
  if [[ "$identity" != - ]]; then
    args+=(--timestamp)
    if [[ "$kind" == executable ]]; then
      args+=(--options runtime)
    fi
  fi
  /usr/bin/codesign "${args[@]}" "$path"
}

submit_notary() {
  local args=(--keychain-profile "$notary_profile" --wait --output-format json)
  if [[ -n "$keychain" ]]; then
    args+=(--keychain "$keychain")
  fi
  /usr/bin/xcrun notarytool submit "$1" "${args[@]}" > "$work/notary-result.json"
  [[ "$(/usr/bin/plutil -extract status raw -o - "$work/notary-result.json")" == Accepted ]] || fail 'Apple did not accept the notarization submission.'
}

# Codesign writes into a private staging folder because signing mounted HFS
# images can fail. The input app is inspected as data and is never launched.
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

sign_code "$app/Contents/Resources/bin/quorgi" executable
sign_code "$app" executable
/usr/bin/codesign --verify --deep --strict "$app"
if [[ -n "$notary_profile" ]]; then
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
  /usr/sbin/diskutil image create from --format UDZO "$work/writable.dmg" "$final" >/dev/null
else
  /usr/bin/hdiutil convert "$work/writable.dmg" -format UDZO -o "$final" >/dev/null
fi
sign_code "$final" container
/usr/bin/codesign --verify --strict "$final"
if [[ -n "$notary_profile" ]]; then
  submit_notary "$final"
  /usr/bin/xcrun stapler staple "$final"
  /usr/bin/xcrun stapler validate "$final"
fi
# A hard link publishes the verified image atomically and fails if another
# process has already created the destination. The private source is removed
# by the cleanup trap after publication.
/bin/link "$final" "$output"
