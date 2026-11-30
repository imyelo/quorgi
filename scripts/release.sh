#!/usr/bin/env bash
#
# Release one version to crates.io and npm.
#
# The order below is a dependency, not a preference: the registry drops every
# `path` in a manifest, so `quorgi-core` has to be live before `quorgi-providers`
# can be packaged, and the npm wrapper wraps the binary that `quorgi-cli` ships.
#
# Every step is safe to re-run. A version already on a registry is skipped, so a
# release that stopped halfway continues from where it stopped instead of failing
# on its own history.
#
#   scripts/release.sh --check        verify the state and print the plan, no upload
#   scripts/release.sh                publish the version in the manifests
#   scripts/release.sh --bump minor   bump, commit, then publish
#   scripts/release.sh --yes          no confirmation prompt
#   scripts/release.sh --skip-npm     crates.io only
#   scripts/release.sh --push         push the bookmark and the tag at the end
#
set -euo pipefail

cd "$(dirname "$0")/.."
root=$(pwd)

crates="quorgi-core quorgi-providers quorgi quorgi-mcp quorgi-cli"
npm_dir="packages/esm"
npm_name="quorgi"
bookmark="main"

check_only=0
assume_yes=0
skip_npm=0
push=0
bump=""

usage() {
  sed -n '2,/^set -euo/p' "$0" | sed 's/^# \{0,1\}//; $d'
}

die() {
  printf 'release: %s\n' "$*" >&2
  exit 1
}

note() {
  printf 'release: %s\n' "$*"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --check) check_only=1 ;;
    --yes | -y) assume_yes=1 ;;
    --skip-npm) skip_npm=1 ;;
    --push) push=1 ;;
    --bump)
      [ $# -ge 2 ] || die "--bump takes patch, minor, major or X.Y.Z"
      bump="$2"
      shift
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      printf 'release: unknown option %s\n\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
  shift
done

# --- the repository -------------------------------------------------------

vcs() {
  if [ -d .jj ]; then echo jj; else echo git; fi
}

# An empty working copy is the precondition for everything below: `cargo publish`
# refuses a dirty tree, and a dirty tree would also mean the tag names a commit
# that is not what was uploaded.
is_clean() {
  if [ "$(vcs)" = jj ]; then
    [ -z "$(jj diff --summary)" ]
  else
    [ -z "$(git status --porcelain)" ]
  fi
}

# --- the version ----------------------------------------------------------

read_version() {
  awk '
    /^\[/ { section = $0 }
    section == "[workspace.package]" && /^version = / { gsub(/"/, "", $3); print $3; exit }
  ' Cargo.toml
}

# The four siblings in [workspace.dependencies] must carry the same number: the
# published crate has no path, so a stale one here publishes a dependency on the
# previous release.
read_dep_versions() {
  grep -E '^quorgi[a-z-]* = \{ version = "' Cargo.toml |
    sed 's/.*version = "\([^"]*\)".*/\1/' |
    sort -u
}

read_npm_version() {
  node -p 'require("./'"$npm_dir"'/package.json").version'
}

read_lock_version() {
  node -p 'const j = require("./'"$npm_dir"'/package-lock.json"); j.version + " " + j.packages[""].version'
}

verify_versions() {
  local expected="$1" seen

  [ "$(read_version)" = "$expected" ] ||
    die "Cargo.toml says $(read_version) under [workspace.package], not $expected"

  seen=$(read_dep_versions)
  [ "$seen" = "$expected" ] ||
    die "[workspace.dependencies] says ${seen//$'\n'/, }, not $expected; a published crate resolves its siblings from the registry"

  [ "$(read_npm_version)" = "$expected" ] ||
    die "$npm_dir/package.json says $(read_npm_version), not $expected"

  [ "$(read_lock_version)" = "$expected $expected" ] ||
    die "$npm_dir/package-lock.json says $(read_lock_version), not $expected"
}

bump_semver() {
  local current="$1" kind="$2" major minor patch
  IFS=. read -r major minor patch <<<"$current"
  case "$kind" in
    major) echo "$((major + 1)).0.0" ;;
    minor) echo "$major.$((minor + 1)).0" ;;
    patch) echo "$major.$minor.$((patch + 1))" ;;
  esac
}

write_version() {
  local new="$1"

  perl -0pi -e "s/(\[workspace\.package\]\n(?:[^\[\n][^\n]*\n)*?version = )\"[^\"]*\"/\${1}\"$new\"/" Cargo.toml
  perl -pi -e "s/^(quorgi[a-z-]* = \{ version = )\"[^\"]*\"/\${1}\"$new\"/" Cargo.toml

  # package.json is hand-formatted, with arrays kept on one line; change only its
  # version line so a bump does not arrive as a reformatting commit.
  perl -pi -e "s/^  \"version\": \"[^\"]*\",\$/  \"version\": \"$new\",/" "$npm_dir/package.json"

  # package-lock.json is generated, and rewriting it as JSON matches npm's own
  # output. It carries the version twice: at the top and under packages[""].
  node -e '
    const fs = require("fs");
    const path = process.argv[2];
    const json = JSON.parse(fs.readFileSync(path, "utf8"));
    json.version = process.argv[1];
    if (json.packages && json.packages[""]) json.packages[""].version = process.argv[1];
    fs.writeFileSync(path, JSON.stringify(json, null, 2) + "\n");
  ' "$new" "$npm_dir/package-lock.json"

  # The lockfile records the workspace members' versions; leaving it stale makes
  # `cargo publish` refuse with a lock that needs updating.
  cargo metadata --format-version 1 >/dev/null

  verify_versions "$new"
}

# --- the registries -------------------------------------------------------

# absent | published | yanked
crate_state() {
  local name="$1" version="$2" json
  if json=$(curl -fsS -H 'User-Agent: quorgi-release' "https://crates.io/api/v1/crates/$name" 2>/dev/null); then
    printf '%s' "$json" | node -e '
      let body = "";
      process.stdin.on("data", (chunk) => (body += chunk)).on("end", () => {
        const version = process.argv[1];
        const found = JSON.parse(body).versions.find((v) => v.num === version);
        console.log(!found ? "absent" : found.yanked ? "yanked" : "published");
      });
    ' "$version"
  else
    echo absent
  fi
}

npm_published() {
  npm view "$npm_name@$1" version >/dev/null 2>&1
}

# --- the release ----------------------------------------------------------

preflight() {
  local version="$1" blocking=0 name state

  if ! is_clean; then
    note "the working copy has changes; commit them, or shelf them with 'jj squash'/'git stash'"
    blocking=1
  fi

  if [ ! -f "$HOME/.cargo/credentials.toml" ] && [ -z "${CARGO_REGISTRY_TOKEN:-}" ]; then
    note "no crates.io token; run 'cargo login'"
    blocking=1
  fi

  if ! npm whoami >/dev/null 2>&1; then
    note "not logged in to npm; run 'npm login'"
    blocking=1
  fi

  if ! verify_versions "$version"; then
    blocking=1
  fi

  for name in $crates; do
    state=$(crate_state "$name" "$version")
    if [ "$state" = yanked ]; then
      note "$name $version was yanked; a number is never released twice, pick the next one"
      blocking=1
    fi
  done

  [ "$blocking" = 0 ]
}

print_plan() {
  local version="$1" name state

  note "version $version"
  for name in $crates; do
    state=$(crate_state "$name" "$version")
    case "$state" in
      published) printf 'release:   %-20s skip: already on crates.io\n' "$name" ;;
      yanked) printf 'release:   %-20s BLOCKED: %s is yanked\n' "$name" "$version" ;;
      *) printf 'release:   %-20s publish\n' "$name" ;;
    esac
  done

  if [ "$skip_npm" = 1 ]; then
    printf 'release:   %-20s skip: --skip-npm\n' "$npm_name (npm)"
  elif npm_published "$version"; then
    printf 'release:   %-20s skip: already on npm\n' "$npm_name (npm)"
  else
    printf 'release:   %-20s publish\n' "$npm_name (npm)"
  fi
}

publish_crates() {
  local version="$1" name state

  for name in $crates; do
    state=$(crate_state "$name" "$version")
    case "$state" in
      published) note "skip $name $version: already on crates.io" ;;
      yanked) die "$name $version is yanked; publishing it again is impossible, bump the version" ;;
      *)
        note "publishing $name $version"
        cargo publish -p "$name"
        ;;
    esac
  done
}

publish_npm() {
  local version="$1"

  if npm_published "$version"; then
    note "skip $npm_name $version: already on npm"
    return 0
  fi

  note "publishing $npm_name $version to npm"
  # No --prefix: npm 11 looks for package.json in the invoker's directory, so the
  # only reliable way is to stand in it.
  if ! (cd "$npm_dir" && npm publish); then
    note "npm publish failed. If it reported EOTP, npm wants a one-time code in a browser; finish it by hand:"
    note "  cd $npm_dir && npm publish"
    return 1
  fi
}

# The tag names the commit whose tree was uploaded. `@` is the empty working-copy
# commit, so that commit is `@-`; tagging it instead of `@` keeps the tag off an
# empty commit.
tag_release() {
  local version="$1" tag="v$version" current

  if [ "$(vcs)" = jj ]; then
    jj tag set "$tag" -r @-
    jj bookmark set "$bookmark" -r @-
  else
    git tag "$tag"
    current=$(git symbolic-ref --short -q HEAD || true)
    if [ "$current" != "$bookmark" ]; then
      git branch -f "$bookmark" HEAD
    fi
  fi
  note "tagged $tag and moved $bookmark to it"
}

push_release() {
  local tag="v$1"

  if [ "$(vcs)" = jj ]; then
    jj git push --bookmark "$bookmark" --tag "$tag"
  else
    git push origin "$bookmark" "$tag"
  fi
}

# --- main -----------------------------------------------------------------

version=$(read_version)
[ -n "$version" ] || die "cannot read the version from Cargo.toml"

if [ -n "$bump" ]; then
  [ "$check_only" = 0 ] || die "--bump writes; drop it with --check"
  is_clean || die "the working copy has changes; --bump commits, and that needs a clean start"

  case "$bump" in
    patch | minor | major) version=$(bump_semver "$version" "$bump") ;;
    [0-9]*.[0-9]*.[0-9]*) version="$bump" ;;
    *) die "--bump takes patch, minor, major or X.Y.Z" ;;
  esac

  note "bumping to $version"
  write_version "$version"
  if [ "$(vcs)" = jj ]; then
    jj describe -m "chore(release): v$version"
    jj new
  else
    git add -A
    git commit -m "chore(release): v$version"
  fi
fi

preflight "$version" || die "the release cannot start; fix what is listed above"
print_plan "$version"

if [ "$check_only" = 1 ]; then
  note "check only, nothing uploaded"
  exit 0
fi

if [ "$assume_yes" = 0 ]; then
  printf 'release: publish %s to crates.io%s? [y/N] ' "$version" \
    "$([ "$skip_npm" = 1 ] && echo '' || echo ' and npm')"
  read -r answer
  case "$answer" in
    y | Y | yes) ;;
    *) note "aborted"; exit 1 ;;
  esac
fi

publish_crates "$version"

if [ "$skip_npm" = 0 ]; then
  publish_npm "$version" || die "the crates are live; finish npm, then re-run to tag"
fi

tag_release "$version"

if [ "$push" = 1 ]; then
  push_release "$version"
else
  note "not pushed; 'scripts/release.sh --push' or 'jj git push --bookmark $bookmark --tag v$version' when ready"
fi
