# Release guide

**Merge the Release Please PR to approve a release.** After changes land on `main`, Release Please uses Conventional Commits and file paths to prepare one PR with the affected components, their next versions and their changelogs. Review the proposed versions and dependency changes together. Merging that PR creates a Git tag and a GitHub Release for each component in the plan.

### What ships

| Change | Components in the release PR | Delivery |
| --- | --- | --- |
| Desktop UI only | Desktop | Build the desktop packages and attach them to the desktop release |
| npm wrapper only | npm `quorgi` | Publish the wrapper to npm |
| Compatible CLI fix | `quorgi-cli` and desktop | Publish the crate and package the updated binary in the desktop app |
| A Rust library changes | That crate and its affected dependents | Publish the selected crates in dependency order, then deliver desktop when the bundled CLI changes |

Each crate owns its version in `crates/*/Cargo.toml`. The npm package owns `packages/esm/package.json` and the desktop app owns `packages/desktop/mygo.json`. A change to the external CLI runs the npm wrapper’s contract tests in CI. Change the wrapper or its declared compatibility requirements when the CLI interface changes.

For a release-worthy change to the root `Cargo.toml`, name the directly affected crates in the commit scope, for example `fix(quorgi-mcp): update the protocol dependency`. Separate multiple crate names with commas. With a generic scope, the planner uses the crate directories changed in the commit, or all five crates if only shared files changed. A release-worthy change to `Cargo.lock` alone rebuilds the CLI and its desktop bundle.

The first plan starts the five crates and the npm wrapper at their published version, `0.2.1`. The desktop starts at `0.2.2`, the last release with desktop assets. Subsequent releases use `rust-<crate>-v<version>`, `npm-quorgi-v<version>`, and `desktop-v<version>`. For example, `rust-quorgi-v0.3.0` identifies the Rust API crate. Existing `v*` tags and downloads remain available.

The release workflow consumes the components released in the same run. This matters because tags created with the repository’s `GITHUB_TOKEN` do not start another push workflow. A release-please PR created with that token can show **Approve workflows to run** on GitHub. Start its checks and review their results before merging. [GitHub workflow triggers](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow#triggering-a-workflow-from-a-workflow)

## Configure GitHub before the first release

- Protect `main`, require reviewed PRs and passing CI, and enable **Allow GitHub Actions to create and approve pull requests** in the repository’s Actions settings. The planner checks that GitHub reports `main` as protected.
- Protect the release tags from updates and deletion. Allow the release workflow to create tags matching `rust-*-v*`, `npm-quorgi-v*`, and `desktop-v*`.
- Restrict the `crates-io`, `npm`, `macos-signing`, and `release-recovery` environments to the `main` branch. Put `CARGO_REGISTRY_TOKEN` in `crates-io` and `NPM_TOKEN` in `npm`, scoped to publishing their respective packages. Put Apple credentials in `macos-signing` as described below. Configure required reviewers for manual recovery.

To test release planning locally, run `npm ci --prefix .github/release-please --ignore-scripts`, then `npm test --prefix .github/release-please`. The tests exercise Release Please with the repository manifests and simulated GitHub history.

## Local desktop packaging

```sh
mise run release --check --desktop-platform darwin/universal
mise run release --desktop-platform darwin/universal
```

The first command prints the local packaging plan. The second builds the selected desktop target and signs its DMG with the mise release environment and local keychain. The resulting file is under `target/desktop/darwin-universal/`. Use the existing-DMG task below to sign an image you have already built.

## Homebrew tap

After the desktop release has its final assets, manually update `Casks/quorgi.rb` in `imyelo/homebrew-tap`.

1. Set `version` to the desktop release version and `sha256` to the `quorgi-<version>.dmg` entry in that release’s `SHA256SUMS.txt`.
2. On the first desktop component release, change the cask’s download URL from the legacy `v<version>` tag to `desktop-v<version>`.
3. Run `brew style Casks/quorgi.rb` and `brew audit --cask --strict imyelo/tap/quorgi` in the tap checkout. The installation command is `brew install --cask imyelo/tap/quorgi`.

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

For a manual desktop delivery, check out the approved desktop release tag before building. Attach the finished DMG under its release filename and update its entry in the same release’s `SHA256SUMS.txt` using `shasum -a 256` on that final file. Preserve the checksums of the other assets.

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

## Verify delivery

Check the versions listed in the approved release PR against the channels it selected. For crates, check each crate’s version on crates.io. For npm, inspect `npm view quorgi@<version> version`. For desktop, download the packages and `SHA256SUMS.txt` from its component tag, then verify the checksum of the download. The bundled CLI reports its own crate version.

If delivery fails after a component’s GitHub Release exists, use **Actions → Component releases → Run workflow** on `main`. Select the component directory and enter its existing tag. Retry missing Rust dependencies before their dependents. The job verifies the tagged commit and package version. Registry retries skip versions already published, and a desktop retry replaces the release assets and their checksums.

If a published crate is defective, yank that version on crates.io and release a fix under a new version. For npm, release a patched version and deprecate the affected version when appropriate. For desktop, mark the affected GitHub Release and move the Homebrew cask to the corrected desktop release after verifying its DMG.
