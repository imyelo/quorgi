#!/usr/bin/env bash
# Both release channels pack the same files after preparing their own version.
set -euo pipefail

source_dir=${1:?expected npm package directory}
destination=${2:?expected tarball destination}
mkdir -p "$destination"
destination=$(cd "$destination" && pwd)
cd "$source_dir"

npm ci --ignore-scripts
npm run typecheck
npm run build
npm pack --ignore-scripts --pack-destination "$destination"
