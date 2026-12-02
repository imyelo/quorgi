# Release guide

quorgi publishes one synchronized version across four distribution targets: five crates on crates.io, one package on npm, native desktop packages built from `packages/desktop`, and a Homebrew cask that installs those packages. Publish the crates first because the npm wrapper runs the `quorgi` binary installed by `cargo install quorgi-cli`. The desktop package also bundles the compiled `quorgi` binary inside its app resources.

## Packages

| Name | Target | Contents |
| --- | --- | --- |
| `quorgi-core` | crates.io | Domain model, config, credentials, coordination, snapshots |
| `quorgi-providers` | crates.io | Provider adapters |
| `quorgi` | crates.io | Application library crate |
| `quorgi-mcp` | crates.io | Stdio MCP server crate |
| `quorgi-cli` | crates.io | `quorgi` CLI binary |
| `quorgi` | npm | Typed ESM wrapper spawning the CLI binary |
| `Quorgi` | GitHub Releases (`packages/desktop`) | Native MyGo desktop app and menu bar widget bundling `quorgi` |
| `quorgi` | Homebrew cask (`imyelo/homebrew-tap`) | Installs the macOS `Quorgi.app` from Releases and links its bundled CLI |

`quorgi` names the Rust library crate so it matches the npm wrapper package name. Install the CLI binary as `quorgi-cli`.

## The release task

`mise run release` runs the whole sequence: preflight, crates.io and npm publishing in dependency order, desktop packaging with `mygo build`, then the tag and the bookmark. It is a mise file task, `mise-tasks/release`, so it runs under the toolchain mise pins.

```bash
mise run release --check                     # verify versions and print the plan; nothing uploaded or built
mise run release --bump minor                # bump all manifests, commit, publish, and build desktop
mise run release --yes                       # no confirmation prompt
mise run release --skip-npm                  # crates.io and desktop only
mise run release --skip-desktop              # crates.io and npm only
mise run release --desktop-only              # build desktop packages without publishing crates or npm
mise run release --desktop-platform darwin/universal
mise run release --upload-desktop            # upload desktop packages and SHA256SUMS.txt via gh
mise run release --push                      # push the bookmark and the tag when done
```

It is re-runnable. A version already on a registry is skipped, so a release that stopped halfway — npm asking for a one-time code, a dropped connection — continues from where it stopped. A version that was ever yanked is refused instead: the registry never hands a number out twice.

The task is a script rather than a list of mise commands. It must check nine version fields across four manifest files, query both registries, build platform desktop bundles, and stop when npm prompts for a one-time code. A task runner has no conditionals for that.

### Automated desktop releases in CI

When `mise run release --push` pushes a protected `vX.Y.Z` tag, [.github/workflows/release.yml](../.github/workflows/release.yml) verifies that the tag matches `Cargo.toml`, `packages/esm/package.json`, and `packages/desktop/mygo.json`. The workflow builds desktop packages on `macos-latest` (`darwin/universal` `.dmg`) and `ubuntu-latest` (`linux/amd64` `.tar.gz`, `install.sh`, `.deb`, `.rpm`, and `PKGBUILD`). It then attaches the packages and `SHA256SUMS.txt` to the GitHub Release.

Before enabling CI releases, configure these controls in the GitHub repository settings.

1. Under **Rules → Rulesets**, create an active tag ruleset for `v*`. Restrict tag creation, updates and deletion. Grant bypass only to the people or automation authorized to release reviewed commits.
2. Under **Environments**, create `macos-signing`. Select **Selected branches and tags** and add only a **Tag** rule for `v*`. Place the Apple signing and notarization credentials in this environment. Move existing credentials from your credential store and remove repository-level copies and any organization-level grants to this repository. Repository-level credentials remain available to other workflows even when an environment has a secret of the same name.
3. For a manual run select the existing protected tag as the workflow ref, for example `gh workflow run release.yml --ref v0.2.2`. The tag selects both the commit to build and the release to update. Verification stops on a branch, an unprotected tag or a version mismatch.

Both build jobs run with read-only repository access. A separate macOS runner downloads the ad-hoc disk image from that run, signs the bundled CLI and app, then packages and signs the final image. When notarization is configured, it staples tickets to both the app and the image. Only the GitHub Release upload job receives repository write access.

For a manual desktop release, `mise run release --desktop-only --upload-desktop` builds the selected targets. For each macOS target it signs the finished DMG with the mise release environment and local keychain, completing any configured notarization before computing `SHA256SUMS.txt` and uploading. Use `--desktop-platform darwin/universal` for the universal image used by the Homebrew cask.

### Homebrew tap

The shared tap lives in a separate repository, `imyelo/homebrew-tap`. Use one file per macOS app under `Casks/`, starting with `Casks/quorgi.rb`.

After each Quorgi release, update the cask by hand in the tap repository:

1. Open the published Quorgi release and download `SHA256SUMS.txt`. Find the entry for the final universal disk image, `quorgi-<version>.dmg`.
2. In `Casks/quorgi.rb`, set `version` to the tag without the leading `v` and `sha256` to that image's checksum. The cask URL should resolve to the DMG on the same release.
3. Check the updated cask from the tap checkout with `brew style Casks/quorgi.rb` and `brew audit --cask --strict imyelo/tap/quorgi`, then commit the update in the tap.

Once the cask is published, users can install it with:

```bash
brew install --cask imyelo/tap/quorgi
```

Gatekeeper can block the first launch of ad-hoc builds. Configure Developer ID signing and notarization before distributing the cask to users.

The sections below are the same sequence by hand, and the description of what the task does.

## Authenticate once per machine

```bash
cargo login
npm login
gh auth login   # only needed for --upload-desktop
```

## Bump the version

Update the version number in all nine fields across four files so they match:

1. `[workspace.package] version` in `Cargo.toml`.
2. All four `version = "..."` entries under `[workspace.dependencies]` in `Cargo.toml` (`quorgi-core`, `quorgi`, `quorgi-mcp`, `quorgi-providers`). crates.io strips path fields and resolves siblings from the registry.
3. `version` in `packages/esm/package.json`.
4. Both `version` fields (`version` and `packages[""].version`) in `packages/esm/package-lock.json`.
5. `version` in `packages/desktop/mygo.json`.

## Publish crates and npm in dependency order

```bash
cargo publish --dry-run -p quorgi-core
cargo publish -p quorgi-core

cargo publish -p quorgi-providers
cargo publish -p quorgi
cargo publish -p quorgi-mcp
cargo publish -p quorgi-cli

npm publish              # run inside packages/esm; npm publish ignores --prefix
```

Only `quorgi-core` passes `--dry-run` before the first release because the other crates resolve their workspace siblings from crates.io. If the next `cargo publish` reports a missing crate, wait a minute for the crates.io index to update and retry.

`npm publish` runs `prepack` automatically and builds `packages/esm/dist`.

## Build the desktop app

Building the desktop app requires Rust 1.99 or newer and Go 1.27.3 or newer. `mygo build` runs `packages/desktop/bundle-cli.sh` to compile `quorgi-cli --release --locked` and embed it inside the app bundle:

```bash
# Host platform (for example darwin/arm64 or linux/amd64)
go -C packages/desktop tool mygo build

# Universal macOS bundle and DMG (requires both Apple Rust targets installed)
rustup target add aarch64-apple-darwin x86_64-apple-darwin
QUORGI_DESKTOP_PLATFORMS=darwin/universal go -C packages/desktop tool mygo build -platform darwin/universal
```

Outputs are written under `target/desktop/<os>-<arch>/`:

- **macOS**: `Quorgi.app` and `quorgi-<version>-<arch>.dmg`, or `quorgi-<version>.dmg` for `darwin/universal`. Direct MyGo builds use ad-hoc signing. The release task signs the DMG separately.
- **Linux**: `quorgi` executable, `quorgi.desktop`, `quorgi.png`, `quorgi-<version>-linux-<arch>.tar.gz`, `install.sh`, `.deb`, `.rpm`, and `PKGBUILD`.

### Signing and notarization

The `[env]` table in [mise.release.toml](../mise.release.toml) defines two public release settings. `QUORGI_MACOS_SIGNING_IDENTITY` selects the Developer ID Application certificate, and `QUORGI_MACOS_NOTARY_PROFILE` names the keychain entry used by Apple’s notary service. CI reads these two literal strings from the tagged commit. On your Mac, mise loads them when you select the `release` environment.

To use a different identity or profile on one machine, override the corresponding setting under `[env]` in the untracked `mise.release.local.toml`. An empty local profile selects signing without notarization. Keep the certificate's private key and the notarization credentials in Keychain. List available signing identities with `security find-identity -v -p codesigning`.

Set `KEY_ID` and `ISSUER_ID` to your App Store Connect key and issuer IDs. Store notarization credentials once under the effective profile name:

```bash
profile=$(mise -E release exec -- printenv QUORGI_MACOS_NOTARY_PROFILE)
xcrun notarytool store-credentials "$profile" \
  --key "$HOME/private_keys/AuthKey_${KEY_ID}.p8" \
  --key-id "$KEY_ID" --issuer "$ISSUER_ID"
```

An API key (team key, `Developer` role) is revocable on its own, unlike the app-specific password of an Apple ID, which also unlocks iCloud and mail for that account. Download the `.p8` once from App Store Connect, keep it out of the repository, and delete local copies after storing the profile.

The difference is visible in Gatekeeper's verdict: `spctl -a -vv -t exec Quorgi.app` reports `source=Unnotarized Developer ID` until the ticket is stapled, and `accepted` after.

#### Sign an existing disk image on your Mac

With the Developer ID identity and notary profile set up as above, run:

```sh
mise -E release run sign-macos target/desktop/darwin-universal/quorgi-0.2.2.dmg
```

It signs the bundled CLI and app, notarizes and staples the app, then signs, notarizes and staples the new DMG. It saves the result in `signed/` beside the input, with the original filename. An existing output file stops the task. To select another destination, pass its path as the second argument. Use `--skip-notarize` to skip notarization for one run.

For a manual release, upload the finished DMG under its release filename. Run `shasum -a 256` on that DMG and update its entry in the release's `SHA256SUMS.txt` before updating the Homebrew cask.

#### CI signing credentials

Configure the signing certificate and password in the `macos-signing` environment for Developer ID signing. Add all three `MACOS_NOTARY_*` secrets for notarization. With all five secrets absent, CI publishes the original ad-hoc image. An incomplete credential group fails the release.

| Secret | Contents |
| --- | --- |
| `MACOS_SIGNING_CERTIFICATE` | base64 of the exported `.p12` Developer ID certificate |
| `MACOS_SIGNING_PASSWORD` | password of that `.p12` |
| `MACOS_NOTARY_KEY` | base64 of the `AuthKey_<key-id>.p8` App Store Connect API key |
| `MACOS_NOTARY_KEY_ID` | key ID of that API key (10 characters) |
| `MACOS_NOTARY_ISSUER` | issuer UUID shown above the key list in App Store Connect |

Rotate the API key from App Store Connect → Users and Access → Integrations: revoke the old key, generate a new one, replace the three `MACOS_NOTARY_*` secrets. Revoking the key invalidates nothing already notarized; only future submissions stop.

## Verify the release

```bash
cargo install quorgi-cli --force
quorgi --version

cd "$(mktemp -d)" && npm install quorgi
node -e 'import("quorgi").then((m) => console.log(Object.keys(m)))'
```

On macOS, verify the bundled desktop app and its embedded CLI version:

```bash
target/desktop/darwin-universal/Quorgi.app/Contents/Resources/bin/quorgi --version
open target/desktop/darwin-universal/Quorgi.app
```

Confirm on crates.io that each crate's README renders, repository links resolve, docs.rs builds all five crates, and GitHub Releases carries the expected desktop packages and `SHA256SUMS.txt`.

## Recover from a bad release

crates.io never deletes a published version or frees a crate name. Yank the broken version, fix the bug, and publish a patch release:

```bash
cargo yank --version 0.1.0 quorgi-core
```

A yanked number is burnt, not recycled: the replacement has to be a number the registry has never seen. Always `cargo yank` rather than deleting, and check that the next release number is unused before the bump.

Leave broken npm versions in place and supersede them with a new patch version. For a broken desktop build on GitHub Releases, yank or mark the release broken and cut a new patch version across all manifests.

## Not `np`

`np` is an npm release helper: bump `package.json`, run tests, publish, tag git, push. Here that is one of several uploads and none of the ordering. It cannot publish `quorgi-core` before `quorgi-providers`, cannot read `Cargo.toml` or `mygo.json`, cannot bundle `quorgi-cli` into MyGo desktop packages, and does not know a jj bookmark from a git branch. The script keeps the same one-command ergonomics without adding a root `package.json` to a Rust repository just to hold a script alias.
