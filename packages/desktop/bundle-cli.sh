#!/bin/sh
# MyGo merges the host platform's resources into the finished application.
set -eu
platform="$(go env GOHOSTOS)-$(go env GOHOSTARCH)"
destination="resources/$platform/bin"
cargo build --release --locked -p quorgi-cli --target-dir ../../target
mkdir -p "$destination"
install -m 755 ../../target/release/quorgi "$destination/quorgi"
