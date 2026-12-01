#!/bin/sh
# MyGo merges each target platform's resources/<os>-<arch>/ directory into the
# finished application. Set QUORGI_DESKTOP_PLATFORMS (comma-separated, e.g.
# darwin/universal or linux/amd64) to cross-bundle quorgi-cli; otherwise the host
# toolchain builds the host platform binary.
set -eu

host_os="$(go env GOHOSTOS)"
host_arch="$(go env GOHOSTARCH)"
host_platform="$host_os/$host_arch"
targets="${QUORGI_DESKTOP_PLATFORMS:-$host_platform}"

rust_target_for() {
  case "$1" in
    darwin/arm64) echo "aarch64-apple-darwin" ;;
    darwin/amd64) echo "x86_64-apple-darwin" ;;
    linux/amd64) echo "x86_64-unknown-linux-gnu" ;;
    linux/arm64) echo "aarch64-unknown-linux-gnu" ;;
    *)
      printf 'bundle-cli: unsupported desktop platform %s\n' "$1" >&2
      exit 1
      ;;
  esac
}

build_one() {
  target="$1"
  dir_platform="$(printf '%s' "$target" | tr '/' '-')"
  destination="resources/$dir_platform/bin"

  if [ "$target" = "$host_platform" ] && [ -z "${QUORGI_CLI_TARGET:-}" ]; then
    cargo build --release --locked -p quorgi-cli --target-dir ../../target
    built="../../target/release/quorgi"
  else
    rust_target="$(rust_target_for "$target")"
    cargo build --release --locked -p quorgi-cli --target "$rust_target" --target-dir ../../target
    built="../../target/$rust_target/release/quorgi"
  fi

  mkdir -p "$destination"
  install -m 755 "$built" "$destination/quorgi"
}

expanded=""
old_ifs="$IFS"
IFS=","
for raw in $targets; do
  trimmed="$(printf '%s' "$raw" | tr -d '[:space:]')"
  case "$trimmed" in
    "") ;;
    darwin/universal) expanded="$expanded darwin/arm64 darwin/amd64" ;;
    *) expanded="$expanded $trimmed" ;;
  esac
done
IFS="$old_ifs"

for target in $expanded; do
  build_one "$target"
done
